use super::{CodeEvaluatorConfig, protocol};
use async_trait::async_trait;
use colossus_ports::{
    CodeModeBroker, CodeModeEvaluator, CodeModeExecution, CodeModeOperation, RunControl,
    RuntimeExecutionFence, ToolError,
};
use sha2::{Digest as _, Sha256};
use std::{fmt, future::pending, io, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt as _,
    sync::Mutex,
    time::{Instant, sleep, timeout},
};

const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const LEASE_INTERVAL: Duration = Duration::from_millis(500);

#[cfg(target_os = "linux")]
type Transport = tokio::net::UnixStream;
#[cfg(not(target_os = "linux"))]
type Transport = tokio::io::DuplexStream;

pub(crate) struct EvaluatorClient {
    config: CodeEvaluatorConfig,
    key: protocol::Key,
    readiness: Mutex<Option<(Instant, bool)>>,
}

impl EvaluatorClient {
    pub(crate) fn load(config: CodeEvaluatorConfig) -> Result<Arc<Self>, &'static str> {
        config.validate()?;
        if !cfg!(target_os = "linux") {
            return Err("Hosted code evaluation requires Linux");
        }
        let key =
            protocol::read_key(&config.key_file).map_err(|_| "Hosted evaluator key unavailable")?;
        Ok(Arc::new(Self {
            config,
            key,
            readiness: Mutex::new(None),
        }))
    }

    pub(crate) async fn ready(&self) -> bool {
        let mut cache = self.readiness.lock().await;
        if let Some((observed, ready)) = *cache
            && observed.elapsed() < PROBE_INTERVAL
        {
            return ready;
        }
        let ready = self.probe().await;
        *cache = Some((Instant::now(), ready));
        ready
    }

    pub(super) async fn probe(&self) -> bool {
        self.open(protocol::Purpose::Probe, [0; 32]).await.is_ok()
    }

    pub(crate) fn bind(
        self: &Arc<Self>,
        project_id: String,
        user_id: String,
        generation: u64,
        fence: Option<Arc<dyn RuntimeExecutionFence>>,
    ) -> Arc<BoundEvaluator> {
        Arc::new(BoundEvaluator {
            client: self.clone(),
            lease: Lease { fence },
            project_id,
            user_id,
            generation,
        })
    }

    async fn open(
        &self,
        purpose: protocol::Purpose,
        binding: protocol::Binding,
    ) -> io::Result<(Transport, protocol::Version)> {
        timeout(protocol::CONNECT_TIMEOUT, async {
            let mut connection = connect(&self.config.socket).await?;
            let version = protocol::Version::V2;
            match protocol::initiate(&mut connection, &self.key, version, purpose, binding).await {
                Ok(()) => Ok((connection, version)),
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    drop(connection);
                    let version = protocol::Version::V1;
                    let mut legacy = connect(&self.config.socket).await?;
                    protocol::initiate(&mut legacy, &self.key, version, purpose, binding).await?;
                    Ok((legacy, version))
                }
                Err(error) => Err(error),
            }
        })
        .await?
    }
}

#[cfg(target_os = "linux")]
async fn connect(path: &Path) -> io::Result<Transport> {
    Transport::connect(path).await
}

#[cfg(not(target_os = "linux"))]
async fn connect(_path: &Path) -> io::Result<Transport> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Linux evaluator required",
    ))
}

#[cfg(target_os = "linux")]
fn interruptible(connection: Transport) -> io::Result<(Transport, impl FnOnce())> {
    let connection = connection.into_std()?;
    let interrupt = connection.try_clone()?;
    Ok((Transport::from_std(connection)?, move || {
        let _ = interrupt.shutdown(std::net::Shutdown::Both);
    }))
}

pub(crate) struct BoundEvaluator {
    client: Arc<EvaluatorClient>,
    lease: Lease,
    project_id: String,
    user_id: String,
    generation: u64,
}

impl BoundEvaluator {
    pub(crate) async fn ready(&self) -> Result<bool, ToolError> {
        self.lease.verify().await?;
        let ready = self.client.ready().await;
        self.lease.verify().await?;
        Ok(ready)
    }

    fn binding(&self, execution: &CodeModeExecution) -> protocol::Binding {
        let mut digest = Sha256::new();
        digest.update(b"colossus-hosted-code-cell-v1");
        digest.update(self.generation.to_be_bytes());
        for identifier in [
            self.project_id.as_str(),
            self.user_id.as_str(),
            execution.run_id.as_str(),
            execution.cell_id.as_str(),
        ] {
            digest.update((identifier.len() as u64).to_be_bytes());
            digest.update(identifier.as_bytes());
        }
        digest.finalize().into()
    }
}

impl fmt::Debug for BoundEvaluator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("HostedCodeEvaluator")
    }
}

#[async_trait]
impl CodeModeEvaluator for BoundEvaluator {
    async fn verify_placement(&self) -> Result<(), ToolError> {
        self.lease.verify().await
    }

    async fn evaluate(
        &self,
        execution: &CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        control: &RunControl,
    ) -> Result<String, ToolError> {
        check_cancelled(control)?;
        self.lease.verify().await?;
        let (mut connection, version) = self
            .client
            .open(protocol::Purpose::Evaluate, self.binding(execution))
            .await
            .map_err(|_| unavailable())?;
        let ready = timeout(
            protocol::CONNECT_TIMEOUT,
            protocol::read_ready(&mut connection, version),
        )
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
        // Waiting for sandbox startup can outlast the lease. Fence again before
        // the engine sees the ready frame and sends any user source.
        check_cancelled(control)?;
        self.lease.verify().await?;
        #[cfg(target_os = "linux")]
        let (connection, disconnect) = interruptible(connection).map_err(|_| unavailable())?;
        #[cfg(not(target_os = "linux"))]
        let disconnect = || {};
        let (input, output) = tokio::io::split(connection);
        let input = io::Cursor::new(ready).chain(input);
        let mut broker = FencedBroker {
            lease: &self.lease,
            inner: broker,
        };
        let evaluation =
            colossus_code_mode::evaluate_stream(input, output, source, &mut broker, control);
        tokio::pin!(evaluation);
        let output = tokio::select! {
            biased;
            lost = self.lease.lost() => {
                disconnect();
                // Stop the socket immediately while allowing any in-flight
                // broker effect to record its authoritative settlement.
                match evaluation.await {
                    Err(error @ ToolError::OutcomeUnknown(_)) => Err(error),
                    _ => Err(lost),
                }
            }
            result = &mut evaluation => result,
        }?;
        self.lease.verify().await?;
        Ok(output)
    }
}

struct Lease {
    fence: Option<Arc<dyn RuntimeExecutionFence>>,
}

impl Lease {
    async fn verify(&self) -> Result<(), ToolError> {
        let Some(fence) = self.fence.clone() else {
            return Ok(());
        };
        let valid = timeout(
            protocol::CONNECT_TIMEOUT,
            tokio::task::spawn_blocking(move || fence.verify()),
        )
        .await
        .is_ok_and(|verification| verification.is_ok_and(|result| result.is_ok()));
        if !valid {
            return Err(ToolError::Denied(
                "Hosted execution lease unavailable".into(),
            ));
        }
        Ok(())
    }

    async fn lost(&self) -> ToolError {
        if self.fence.is_none() {
            return pending().await;
        }
        loop {
            sleep(LEASE_INTERVAL).await;
            if let Err(error) = self.verify().await {
                return error;
            }
        }
    }
}

struct FencedBroker<'a> {
    lease: &'a Lease,
    inner: &'a mut dyn CodeModeBroker,
}

#[async_trait]
impl CodeModeBroker for FencedBroker<'_> {
    async fn request(
        &mut self,
        operation: CodeModeOperation,
    ) -> Result<serde_json::Value, ToolError> {
        self.lease.verify().await?;
        let result = self.inner.request(operation).await;
        if matches!(result, Err(ToolError::OutcomeUnknown(_))) {
            return result;
        }
        self.lease.verify().await?;
        result
    }
}

fn check_cancelled(control: &RunControl) -> Result<(), ToolError> {
    if control.is_cancelled() {
        return Err(ToolError::Failed("Hosted code evaluation stopped".into()));
    }
    Ok(())
}

fn unavailable() -> ToolError {
    ToolError::Failed("Hosted code evaluator unavailable".into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
