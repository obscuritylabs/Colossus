use crate::{
    protocol::evaluate_stream,
    worker::{PROBE, WORKER, finish, unavailable},
};
use colossus_ports::{CodeModeBroker, RunControl, ToolError};
use colossus_windows_native::{
    BoundPath, ExclusiveAppContainerProfile, current_user_local_app_data_directory,
    system_windows_directory,
};
use colossus_windows_process::{SandboxedChild, SpawnRequest};
use std::{collections::BTreeMap, io, sync::OnceLock, time::Duration};
use tokio::sync::oneshot;

static REGISTERED_IMAGE: OnceLock<Option<colossus_windows_native::FileIdentity>> = OnceLock::new();

pub(super) fn register_image() {
    REGISTERED_IMAGE.get_or_init(|| {
        let executable = std::env::current_exe().ok()?;
        Some(BoundPath::open_immutable_file(&executable).ok()?.identity())
    });
}

fn with_worker<T>(
    argument: &str,
    action: impl FnOnce(&mut SandboxedChild) -> io::Result<T>,
) -> io::Result<T> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    // The fresh no-capabilities package rejects
    // any existing profile.
    let mut profile = ExclusiveAppContainerProfile::create_code_worker(nonce)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let image = BoundPath::open_immutable_file(&std::env::current_exe()?)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if REGISTERED_IMAGE.get().copied().flatten() != Some(image.identity()) {
        return Err(io::Error::other("registered worker image identity changed"));
    }
    let system_root =
        system_windows_directory().map_err(|error| io::Error::other(error.to_string()))?;
    let request = SpawnRequest {
        executable: image.canonical_path().to_owned(),
        arguments: vec![argument.to_owned()],
        // CreateProcessW's activation context requires SystemRoot. Resolve it
        // from the OS and build an exact environment instead of inheriting one.
        environment: BTreeMap::from([
            (
                "SystemRoot".into(),
                system_root.to_string_lossy().into_owned(),
            ),
            (
                "LOCALAPPDATA".into(),
                current_user_local_app_data_directory()
                    .map_err(|error| io::Error::other(error.to_string()))?
                    .to_string_lossy()
                    .into_owned(),
            ),
        ]),
        cwd: system_root,
        appcontainer_sid: profile
            .sid_string()
            .map_err(|error| io::Error::other(error.to_string()))?,
        max_processes: 1,
        max_memory_bytes: 512 * 1024 * 1024,
        proxy_port: None,
        network_filter_id: None,
    };
    let mut child = colossus_windows_process::spawn(&request)
        .map_err(|error| io::Error::other(error.to_string()))?;
    profile
        .verify_process(child.process_handle())
        .map_err(|error| io::Error::other(error.to_string()))?;
    let result = action(&mut child);
    if child
        .wait_timeout(Duration::ZERO)
        .map_err(|error| io::Error::other(error.to_string()))?
        .is_none()
    {
        child
            .terminate(1)
            .map_err(|error| io::Error::other(error.to_string()))?;
    }
    if !child
        .wait_tree_timeout(Duration::from_secs(5))
        .map_err(|error| io::Error::other(error.to_string()))?
    {
        return Err(io::Error::other(
            "code-mode worker cleanup was not confirmed",
        ));
    }
    drop(child);
    profile
        .close()
        .map_err(|error| io::Error::other(error.to_string()))?;
    result
}

pub(super) fn probe(timeout: Duration) -> io::Result<bool> {
    with_worker(PROBE, |child| {
        match child
            .wait_timeout(timeout)
            .map_err(|error| io::Error::other(error.to_string()))?
        {
            Some(0) => Ok(true),
            Some(code) => Err(io::Error::other(format!(
                "restricted worker probe exit {code:#x}"
            ))),
            None => Ok(false),
        }
    })
}

pub(super) async fn evaluate(
    source: &str,
    broker: &mut dyn CodeModeBroker,
    control: &RunControl,
) -> Result<String, ToolError> {
    let (ready, pipe) = oneshot::channel();
    let (lifetime, stop) = std::sync::mpsc::channel::<()>();
    // The native profile is thread-affine. Its owner survives every async wait.
    // Dropping the caller also disconnects stop and terminates the entire Job.
    let (finished, cleanup) = oneshot::channel();
    std::thread::Builder::new()
        .name("colossus-code-job".into())
        .spawn(move || {
            let result = with_worker(WORKER, |child| {
                let read = child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("missing worker stdout"))?;
                let write = child
                    .stdin
                    .take()
                    .ok_or_else(|| io::Error::other("missing worker stdin"))?;
                if ready.send((read, write)).is_ok() {
                    let _ = stop.recv();
                }
                Ok(())
            });
            let _ = finished.send(result);
        })
        .map_err(|_| unavailable())?;
    let (read, write) = pipe.await.map_err(|_| unavailable())?;
    let result = evaluate_stream(
        tokio::fs::File::from_std(read),
        tokio::fs::File::from_std(write),
        source,
        broker,
        control,
    )
    .await;
    drop(lifetime);
    finish(result, matches!(cleanup.await, Ok(Ok(()))))
}
