#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::protocol::evaluate_stream;
use crate::{
    engine,
    protocol::{
        COMPUTE_BUDGET_VERSION, FromWorker, RequestLimit, ToWorker, WORKER_PROTOCOL_VERSION,
        encode, read_sync, write_sync,
    },
};
use colossus_ports::{CodeModeBroker, CodeModeEvaluator, RunControl, ToolError};
use std::{
    io,
    process::ExitCode,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(super) const WORKER: &str = "__code-mode-worker";
#[cfg(target_os = "linux")]
const WORKER_V1: &str = "__code-mode-worker-v1";
pub(super) const PROBE: &str = "__code-mode-probe";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
static REGISTERED: AtomicBool = AtomicBool::new(false);
static CELLS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static AVAILABLE: OnceLock<Result<(), String>> = OnceLock::new();

/// The current executable has explicitly registered and passed a restricted
/// child probe. External Rust embedders must provide their own evaluator.
#[derive(Debug, Clone, Copy)]
pub struct RestrictedCodeEvaluator(());

impl RestrictedCodeEvaluator {
    /// Probe the exact first-party executable once before advertising capability.
    pub fn current_host() -> Option<Self> {
        Self::try_current_host().ok()
    }

    /// Run the same capability check and preserve a local diagnostic for operators.
    pub fn try_current_host() -> io::Result<Self> {
        if !REGISTERED.load(Ordering::Acquire) {
            return Err(io::Error::other("unregistered code-mode host"));
        }
        let result = AVAILABLE.get_or_init(|| match probe() {
            Ok(true) => Ok(()),
            Ok(false) => Err("restricted code-mode probe failed".to_owned()),
            Err(error) => Err(error.to_string()),
        });
        result
            .as_ref()
            .map(|()| Self(()))
            .map_err(|message| io::Error::other(message.clone()))
    }
}

/// Call first in a trusted native executable that implements the worker ABI.
/// This never searches PATH, inspects a workspace or initializes the agent.
pub fn worker_entry() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let arg = args.next();
    let mode = arg.as_deref().and_then(|arg| arg.to_str());
    let version = match mode {
        Some(WORKER | PROBE) => WORKER_PROTOCOL_VERSION,
        #[cfg(target_os = "linux")]
        Some(WORKER_V1) => 1,
        _ => {
            #[cfg(windows)]
            crate::windows::register_image();
            REGISTERED.store(true, Ordering::Release);
            return None;
        }
    };
    if args.next().is_some() {
        return Some(ExitCode::FAILURE);
    }
    // Seed Rust's own per-thread map randomness before filesystem and entropy
    // syscalls are denied. The guest only receives the deterministic clock.
    let _ = std::hash::RandomState::new();
    let result = restrict().and_then(|()| {
        if mode == Some(PROBE) {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            check_kernel_denials()?;
            let result = engine::run(
                "return 6 * 7",
                Box::new(|_| Err(wasmi::Error::new("unexpected probe operation"))),
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
            if result == "42" {
                Ok(())
            } else {
                Err(io::Error::other("code-mode self-test failed"))
            }
        } else {
            run_stdio(version)
        }
    });
    Some(if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_kernel_denials() -> io::Result<()> {
    let file = std::fs::File::open("/etc/passwd");
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0));
    if file.is_ok() || socket.is_ok() {
        return Err(io::Error::other(
            "code worker accessed an ungranted kernel resource",
        ));
    }
    Ok(())
}

fn restrict() -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    tighten_limit(rustix::process::Resource::Cpu, 30)?;
    #[cfg(target_os = "linux")]
    {
        crate::linux::restrict()
    }
    #[cfg(target_os = "macos")]
    {
        colossus_darwin_process::restrict_code_worker()
    }
    #[cfg(windows)]
    {
        colossus_windows_native::AppContainerPrincipal::of_current()
            .map(|_| ())
            .map_err(|error| io::Error::other(error.to_string()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(io::Error::other("unsupported code-mode sandbox"))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn tighten_limit(resource: rustix::process::Resource, maximum: u64) -> io::Result<()> {
    let current = rustix::process::getrlimit(resource)
        .current
        .unwrap_or(u64::MAX);
    let bound = Some(current.min(maximum));
    rustix::process::setrlimit(
        resource,
        rustix::process::Rlimit {
            current: bound,
            maximum: bound,
        },
    )?;
    Ok(())
}

fn run_stdio(version: u32) -> io::Result<()> {
    write_sync(io::stdout().lock(), &FromWorker::Ready { version })?;
    let ToWorker::Start { source } = read_sync(io::stdin().lock())? else {
        return Err(io::Error::other("expected code-mode start"));
    };
    let mut next = 1;
    let mut requests = RequestLimit::default();
    let exchange = move |operation| {
        let id = next;
        next += 1;
        if !requests.admit(id, &operation) {
            return Err(wasmi::Error::new("code-mode request count exceeded"));
        }
        write_sync(io::stdout().lock(), &FromWorker::Request { id, operation })
            .map_err(transport)?;
        match read_sync(io::stdin().lock()).map_err(transport)? {
            ToWorker::Reply {
                id: reply_id,
                result,
            } if reply_id == id => encode(&result).map_err(transport),
            _ => Err(wasmi::Error::new("invalid code-mode reply")),
        }
    };
    let terminal = match engine::run(&source, Box::new(exchange)) {
        Ok(output) => FromWorker::Done { output },
        Err(error) if error.as_trap_code() == Some(wasmi::TrapCode::OutOfFuel) => {
            if version >= COMPUTE_BUDGET_VERSION {
                FromWorker::ComputeBudgetExceeded {}
            } else {
                FromWorker::Failed {
                    message: "code cell execution failed".into(),
                }
            }
        }
        Err(error) => FromWorker::Failed {
            message: error.to_string(),
        },
    };
    write_sync(io::stdout().lock(), &terminal)
}

fn transport(_: io::Error) -> wasmi::Error {
    wasmi::Error::new("code-mode broker connection failed")
}

#[cfg(target_os = "linux")]
fn command(arg: &str) -> std::process::Command {
    use std::process::{Command, Stdio};
    let mut command = Command::new("/proc/self/exe");
    command
        .current_dir("/")
        .env_clear()
        .arg(arg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// Spawn the current registered Linux host as a fresh worker. Its only
/// rendezvous is private stdio and its READY frame follows kernel confinement.
#[cfg(target_os = "linux")]
pub fn spawn_host_worker() -> io::Result<tokio::process::Child> {
    spawn_registered_worker(WORKER)
}

/// Spawn the same restricted worker with version-one frames for an authenticated
/// legacy Hosted client. Both versions enforce the same execution limits.
#[cfg(target_os = "linux")]
pub fn spawn_host_worker_v1() -> io::Result<tokio::process::Child> {
    spawn_registered_worker(WORKER_V1)
}

#[cfg(target_os = "linux")]
fn spawn_registered_worker(argument: &str) -> io::Result<tokio::process::Child> {
    if !REGISTERED.load(Ordering::Acquire) {
        return Err(io::Error::other("unregistered code-mode host"));
    }
    tokio::process::Command::from(command(argument))
        .kill_on_drop(true)
        .spawn()
}

fn probe() -> io::Result<bool> {
    #[cfg(windows)]
    {
        crate::windows::probe(PROBE_TIMEOUT)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        #[cfg(target_os = "linux")]
        let mut child = command(PROBE).spawn()?;
        #[cfg(target_os = "macos")]
        let mut child = crate::macos::launch(PROBE)?.child;
        let started = std::time::Instant::now();
        while started.elapsed() < PROBE_TIMEOUT {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(target_os = "linux")]
        {
            child.kill()?;
            child.wait()?;
        }
        #[cfg(target_os = "macos")]
        {
            child.kill_and_reap()?;
        }
        Ok(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(false)
    }
}

#[async_trait::async_trait]
impl CodeModeEvaluator for RestrictedCodeEvaluator {
    async fn evaluate(
        &self,
        _execution: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        control: &RunControl,
    ) -> Result<String, ToolError> {
        let _capacity = CELLS
            .try_acquire()
            .map_err(|_| ToolError::Failed("restricted code worker capacity is full".into()))?;
        #[cfg(windows)]
        {
            crate::windows::evaluate(source, broker, control).await
        }
        #[cfg(target_os = "linux")]
        {
            let mut worker = spawn_host_worker().map_err(|_| unavailable())?;
            let input = worker.stdout.take().ok_or_else(unavailable)?;
            let output = worker.stdin.take().ok_or_else(unavailable)?;
            let result = evaluate_stream(input, output, source, broker, control).await;
            let _ = worker.start_kill();
            finish(result, worker.wait().await.is_ok())
        }
        #[cfg(target_os = "macos")]
        {
            let mut worker = crate::macos::launch(WORKER).map_err(|_| unavailable())?;
            let result = evaluate_stream(
                tokio::fs::File::from_std(worker.output),
                tokio::fs::File::from_std(worker.input),
                source,
                broker,
                control,
            )
            .await;
            finish(result, worker.child.kill_and_reap().is_ok())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (source, broker, control);
            Err(unavailable())
        }
    }
}

pub(super) fn finish(
    result: Result<String, ToolError>,
    cleaned_up: bool,
) -> Result<String, ToolError> {
    if !cleaned_up && matches!(result, Ok(_) | Err(ToolError::CodeComputeBudgetExceeded)) {
        Err(ToolError::OutcomeUnknown(
            "code worker teardown was not confirmed".into(),
        ))
    } else {
        result
    }
}

pub(super) fn unavailable() -> ToolError {
    ToolError::Failed("restricted code-mode worker is unavailable".into())
}
