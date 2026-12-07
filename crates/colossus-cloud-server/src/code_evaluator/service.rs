use super::{
    CodeEvaluatorConfig, EvaluatorClient,
    protocol::{self, ACK, CONNECT_TIMEOUT, Key, Purpose, Version},
};
use std::{
    env, fs, io,
    os::unix::fs::{FileTypeExt as _, PermissionsExt as _},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    net::{UnixListener, UnixStream},
    process::Child,
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, watch},
    task::JoinSet,
    time::{Instant, sleep_until, timeout},
};

// The engine meters its compute separately. The service retires abandoned
// idle channels while leaving time for a pending broker approval.
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const MAX_CONNECTIONS: usize = 12;
const MAX_EVALUATIONS: usize = 4;

pub(super) fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [command, socket, key_file] = args.as_slice() else {
        return Err(bad_arguments());
    };
    let config = CodeEvaluatorConfig {
        socket: socket.into(),
        key_file: key_file.into(),
    };
    config.validate().map_err(io::Error::other)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            match command.to_str() {
                Some("serve") => serve(config).await,
                Some("check") => {
                    let client = EvaluatorClient::load(config).map_err(io::Error::other)?;
                    if client.probe().await {
                        Ok(())
                    } else {
                        Err(io::Error::other("Hosted evaluator not ready"))
                    }
                }
                _ => Err(bad_arguments()),
            }
        })
}

async fn serve(config: CodeEvaluatorConfig) -> io::Result<()> {
    let key = Arc::new(protocol::read_key(&config.key_file)?);
    let listener = bind(&config.socket).await?;
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let evaluations = Arc::new(Semaphore::new(MAX_EVALUATIONS));
    let probes = Arc::new(Semaphore::new(1));
    let mut jobs = JoinSet::new();
    let mut shutdown = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let result = loop {
        tokio::select! {
            _ = shutdown.recv() => break Ok(()),
            _ = interrupt.recv() => break Ok(()),
            _ = jobs.join_next(), if !jobs.is_empty() => {},
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Ok(connection) = connections.clone().try_acquire_owned() {
                        let key = key.clone();
                        let evaluations = evaluations.clone();
                        let probes = probes.clone();
                        jobs.spawn(async move {
                            let _connection = connection;
                            let _ = handle(stream, key.as_ref(), evaluations, probes).await;
                        });
                    }
                }
                Err(error) => break Err(error),
            }
        }
    };
    drop(listener);
    jobs.shutdown().await;
    let _ = fs::remove_file(config.socket);
    result
}

async fn handle(
    mut stream: UnixStream,
    key: &Key,
    evaluations: Arc<Semaphore>,
    probes: Arc<Semaphore>,
) -> io::Result<()> {
    let (version, purpose) = timeout(CONNECT_TIMEOUT, protocol::accept(&mut stream, key)).await??;
    let slots = match purpose {
        Purpose::Probe => probes,
        Purpose::Evaluate => evaluations,
    };
    let _slot = slots
        .try_acquire_owned()
        .map_err(|_| io::Error::other("Hosted evaluator capacity unavailable"))?;
    let mut child = match version {
        Version::V1 => colossus_code_mode::spawn_host_worker_v1()?,
        Version::V2 => colossus_code_mode::spawn_host_worker()?,
    };
    let result = async {
        match purpose {
            Purpose::Probe => {
                timeout(CONNECT_TIMEOUT, probe(&mut stream, &mut child, version)).await?
            }
            Purpose::Evaluate => bridge(stream, &mut child, version).await,
        }
    }
    .await;
    // Stdin closure, disconnected callers, and probe completion all retire the
    // process. The launcher also kills on drop if this connection task aborts.
    let _ = child.kill().await;
    result
}

async fn probe(stream: &mut UnixStream, child: &mut Child, version: Version) -> io::Result<()> {
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Hosted evaluator output unavailable"))?;
    protocol::read_ready(&mut output, version).await?;
    stream.write_u8(ACK).await
}

async fn bridge(mut stream: UnixStream, child: &mut Child, version: Version) -> io::Result<()> {
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Hosted evaluator input unavailable"))?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Hosted evaluator output unavailable"))?;
    let ready = timeout(CONNECT_TIMEOUT, protocol::read_ready(&mut output, version)).await??;
    stream.write_u8(ACK).await?;
    stream.write_all(&ready).await?;
    let (mut reader, mut writer) = stream.split();
    let (activity, last_activity) = watch::channel(Instant::now());
    tokio::select! {
        result = relay(&mut reader, &mut input, &activity) => result,
        result = relay(&mut output, &mut writer, &activity) => result,
        () = idle(last_activity, WORKER_IDLE_TIMEOUT) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Hosted evaluator connection went idle",
        )),
    }
}

async fn relay(
    reader: &mut (impl AsyncRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    activity: &watch::Sender<Instant>,
) -> io::Result<()> {
    let mut buffer = [0; 8 * 1024];
    loop {
        let length = reader.read(&mut buffer).await?;
        if length == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..length]).await?;
        activity.send_replace(Instant::now());
    }
}

async fn idle(mut activity: watch::Receiver<Instant>, limit: Duration) {
    loop {
        let deadline = *activity.borrow_and_update() + limit;
        tokio::select! {
            biased;
            changed = activity.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = sleep_until(deadline) => return,
        }
    }
}

async fn bind(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            match timeout(CONNECT_TIMEOUT, UnixStream::connect(path)).await? {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?;
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "evaluator socket in use",
                    ));
                }
            }
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "unexpected evaluator path",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn bad_arguments() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected serve or check with IPC paths",
    )
}
