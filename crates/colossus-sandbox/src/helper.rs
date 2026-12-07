use super::*;

/// Structured helper failure printed only to the trusted parent process.
#[derive(Debug, Error)]
pub enum SandboxHelperError {
    /// The authenticated job was malformed, expired, or tampered with.
    #[error("invalid sandbox job: {0}")]
    InvalidJob(String),
    /// Native or OCI isolation could not be established.
    #[error("sandbox setup failed: {0}")]
    Setup(String),
    /// The sandboxed command could not be supervised.
    #[error("sandbox execution failed: {0}")]
    Execution(String),
    /// Strict JSON IPC failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Helper standard I/O failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Run the trusted one-shot sandbox helper protocol over stdin/stdout.
pub fn run_helper_stdio() -> Result<(), SandboxHelperError> {
    let encoded_key = std::env::var(HELPER_KEY_VARIABLE)
        .map_err(|_| SandboxHelperError::InvalidJob("helper key is absent".into()))?;
    let key: [u8; 32] = hex::decode(encoded_key)
        .map_err(|error| SandboxHelperError::InvalidJob(error.to_string()))?
        .try_into()
        .map_err(|_| SandboxHelperError::InvalidJob("helper key length is invalid".into()))?;
    let (bytes, input) = read_helper_job()?;
    let signed: SignedSandboxJob = serde_json::from_slice(&bytes)?;
    let job = signed.verify(&key)?;
    if job.has_control_pipe() && bytes.last() != Some(&b'\n') {
        return Err(SandboxHelperError::InvalidJob(
            "controlled helper job must end with a newline".into(),
        ));
    }
    let streaming = job.streaming;
    let control = job
        .has_control_pipe()
        .then(|| HelperControl::new(input, &job.obligations, streaming));
    let mut result = execute_sandbox_job(job, &key, control.as_ref())?;
    if let Some(control) = control.filter(|_| streaming) {
        result.output_truncated |= control.is_truncated();
        result.stdout_base64.clear();
        result.stderr_base64.clear();
        control.emit(ProcessFrame::Completed { result })?;
        control.finish()?;
    } else {
        serde_json::to_writer(std::io::stdout(), &result)?;
    }
    Ok(())
}

/// Probe the Linux namespace operations required to mask protected paths.
///
/// This runs only through the trusted helper executable before an asynchronous runtime
/// starts. The process exits immediately, so its private namespaces are discarded.
#[cfg(target_os = "linux")]
pub fn run_native_protection_probe() -> Result<(), SandboxHelperError> {
    enter_linux_protected_namespace()?;
    drop_linux_namespace_privileges()
}

/// Non-Linux native backends do not require the rootless mount-namespace probe.
#[cfg(not(target_os = "linux"))]
pub fn run_native_protection_probe() -> Result<(), SandboxHelperError> {
    Err(SandboxHelperError::Setup(
        "the native protected-path probe is available only on Linux".into(),
    ))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SandboxJobResult {
    pub(super) backend: String,
    pub(super) exit_code: Option<i32>,
    pub(super) success: bool,
    pub(super) timed_out: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) stopped: bool,
    pub(super) resource_limit_exceeded: Option<String>,
    pub(super) output_truncated: bool,
    pub(super) stdout_base64: String,
    pub(super) stderr_base64: String,
    #[serde(default)]
    pub(super) observed_origins: Vec<String>,
}

pub(super) fn execute_sandbox_job(
    job: SandboxJob,
    key: &[u8; 32],
    control: Option<&HelperControl>,
) -> Result<SandboxJobResult, SandboxHelperError> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = key;
    let backend = job.obligations.sandbox_backend.clone();
    if let Some(result) = prelaunch_terminal(&job, control) {
        return Ok(result);
    }
    #[cfg(target_os = "windows")]
    if backend == "oci" {
        return Err(SandboxHelperError::Setup(
            "OCI execution is disabled on Windows until path mapping passes live acceptance".into(),
        ));
    }
    if backend == "windows_job" {
        #[cfg(target_os = "windows")]
        {
            return supervise_windows_job(&job, backend, control);
        }
        #[cfg(not(target_os = "windows"))]
        {
            return Err(SandboxHelperError::Setup(
                "windows_job is available only on Windows".into(),
            ));
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if backend == "native" && std::env::var_os(NATIVE_INNER_VARIABLE).is_none() {
        return supervise_native_inner(&job, backend, key, control);
    }
    let mut oci_network = if backend == "oci" && !job.obligations.network_destinations.is_empty() {
        Some(OciNetworkResources::start(&job)?)
    } else {
        None
    };
    let mut command = match backend.as_str() {
        "native" => native_command(&job)?,
        "oci" => oci_command(
            &job,
            oci_network.as_ref().map(OciNetworkResources::proxy_address),
        )?,
        "broker" if job.obligations.allow_sandbox_downgrade => direct_command(&job),
        "broker" => {
            return Err(SandboxHelperError::Setup(
                "broker downgrade was not explicitly authorized".into(),
            ));
        }
        "external" | "danger_full_access" => direct_command(&job),
        other => {
            return Err(SandboxHelperError::Setup(format!(
                "unknown sandbox backend {other}"
            )));
        }
    };
    let mut result = supervise(&mut command, &job, backend.clone(), control);
    if let Some(network) = oci_network.as_mut() {
        if let Ok(result) = result.as_mut() {
            result.observed_origins = network.observed_origins()?;
        }
        network.cleanup();
    }
    if backend == "oci" && !ensure_oci_resources_absent(&job) {
        return Err(SandboxHelperError::Execution(
            "OCI container or network cleanup could not be confirmed".into(),
        ));
    }
    result
}

pub(super) fn direct_command(job: &SandboxJob) -> Command {
    #[cfg(windows)]
    let executable = colossus_windows_process::compatible_process_path(&job.executable);
    #[cfg(not(windows))]
    let executable = &job.executable;
    let mut command = Command::new(executable);
    configure_command(&mut command, job);
    command
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn supervise_native_inner(
    job: &SandboxJob,
    backend: String,
    key: &[u8; 32],
    control: Option<&HelperControl>,
) -> Result<SandboxJobResult, SandboxHelperError> {
    let signed = SignedSandboxJob::sign(job.clone(), key)
        .map_err(|error| SandboxHelperError::InvalidJob(error.to_string()))?;
    let encoded = serde_json::to_vec(&signed)?;
    if encoded
        .len()
        .saturating_add(usize::from(job.has_control_pipe()))
        > MAX_JOB_BYTES
    {
        return Err(SandboxHelperError::InvalidJob(
            "native inner job exceeds IPC bound".into(),
        ));
    }
    let executable = SandboxExecutorConfig::resolve_helper_executable(None)
        .map_err(|error| SandboxHelperError::Setup(format!("native helper identity: {error}")))?;
    let mut command = Command::new(executable);
    command
        .arg("__sandbox-helper")
        .env_clear()
        .env(HELPER_KEY_VARIABLE, hex::encode(key))
        .env(NATIVE_INNER_VARIABLE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    supervise_native_inner_process(&mut command, job, backend, &encoded, control)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn native_command(job: &SandboxJob) -> Result<Command, SandboxHelperError> {
    if !Sandbox::is_supported() {
        return Err(SandboxHelperError::Setup(
            "native kernel sandbox is unavailable".into(),
        ));
    }
    let workspace = code_workspace::native_root(job)?;
    let mut capabilities = CapabilitySet::new();
    for grant in &job.obligations.filesystem {
        if workspace.is_some() && grant.mode == "write" {
            if Path::new(&grant.root) != job.process.cwd {
                return Err(SandboxHelperError::InvalidJob(
                    "unexpected writable workspace grant".into(),
                ));
            }
            // Landlock opens the descriptor-backed cwd when installing the rule.
            // Seatbelt applies its literal subpath to the resolved file at access time.
            #[cfg(target_os = "linux")]
            let path = PathBuf::from("/proc/self/cwd");
            #[cfg(target_os = "macos")]
            let path = job.process.cwd.clone();
            capabilities.add_fs(nono::capability::FsCapability {
                original: path.clone(),
                resolved: path,
                access: AccessMode::ReadWrite,
                is_file: false,
                source: nono::capability::CapabilitySource::System,
            });
            continue;
        }
        let path = fs::canonicalize(&grant.root)
            .map_err(|error| SandboxHelperError::Setup(error.to_string()))?;
        let access = if grant.mode == "write" {
            AccessMode::ReadWrite
        } else {
            AccessMode::Read
        };
        capabilities = if path.is_dir() {
            capabilities.allow_path(&path, access)
        } else {
            capabilities.allow_file(&path, access)
        }
        .map_err(|error| SandboxHelperError::Setup(error.to_string()))?;
    }
    for path in native_runtime_paths() {
        if !path.exists() {
            continue;
        }
        capabilities = if path.is_dir() {
            capabilities.allow_path(path, AccessMode::Read)
        } else {
            capabilities.allow_file(path, AccessMode::Read)
        }
        .map_err(|error| SandboxHelperError::Setup(error.to_string()))?;
    }
    apply_protected_filesystem(&mut capabilities, job)?;
    capabilities = if let Some(port) = job.proxy_port {
        capabilities.proxy_only(port)
    } else {
        capabilities.block_network()
    };
    #[cfg(target_os = "linux")]
    reject_uninstalled_proxy_fallback(
        Sandbox::apply_auto(&capabilities)
            .map_err(|error| SandboxHelperError::Setup(format!("native apply: {error}")))?,
    )?;
    #[cfg(target_os = "macos")]
    Sandbox::apply_auto(&capabilities)
        .map_err(|error| SandboxHelperError::Setup(format!("native apply: {error}")))?;
    let mut command = Command::new(&job.executable);
    configure_command(&mut command, job);
    if workspace.is_some() {
        command.current_dir(".");
    }
    Ok(command)
}

#[cfg(target_os = "linux")]
pub(super) fn reject_uninstalled_proxy_fallback(
    fallback: nono::sandbox::SeccompNetFallback,
) -> Result<(), SandboxHelperError> {
    // apply_auto installs BlockAll itself. ProxyOnly instead requires a trusted
    // post-fork seccomp-notify supervisor. This helper does not own that channel;
    // accepting the result would start a process without its requested boundary.
    match fallback {
        nono::sandbox::SeccompNetFallback::None | nono::sandbox::SeccompNetFallback::BlockAll => {
            Ok(())
        }
        nono::sandbox::SeccompNetFallback::ProxyOnly { .. } => Err(SandboxHelperError::Setup(
            "native proxy-only TCP isolation requires Landlock network support; \
             the seccomp proxy fallback is not installed by this helper"
                .into(),
        )),
    }
}

#[cfg(target_os = "macos")]
fn apply_protected_filesystem(
    capabilities: &mut CapabilitySet,
    job: &SandboxJob,
) -> Result<(), SandboxHelperError> {
    for path in &job.obligations.protected_filesystem {
        let canonical = fs::canonicalize(path)
            .map_err(|error| SandboxHelperError::Setup(format!("protected path: {error}")))?;
        let path = canonical
            .to_str()
            .ok_or_else(|| SandboxHelperError::Setup("protected path is not valid UTF-8".into()))?;
        let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
        capabilities
            .add_platform_rule(format!("(deny file-read* (subpath \"{escaped}\"))"))
            .map_err(|error| SandboxHelperError::Setup(format!("Seatbelt deny rule: {error}")))?;
        capabilities
            .add_platform_rule(format!("(deny file-write* (subpath \"{escaped}\"))"))
            .map_err(|error| SandboxHelperError::Setup(format!("Seatbelt deny rule: {error}")))?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_protected_filesystem(
    _capabilities: &mut CapabilitySet,
    job: &SandboxJob,
) -> Result<(), SandboxHelperError> {
    use rustix::mount::{MountFlags, mount_bind, mount_remount};

    if job.obligations.protected_filesystem.is_empty() {
        return Ok(());
    }
    enter_linux_protected_namespace()?;

    let mask = std::env::temp_dir().join(format!("colossus-mask-{}", job.job_id));
    fs::create_dir(&mask)
        .map_err(|error| SandboxHelperError::Setup(format!("create path mask: {error}")))?;
    for protected in &job.obligations.protected_filesystem {
        let protected = fs::canonicalize(protected)
            .map_err(|error| SandboxHelperError::Setup(format!("protected path: {error}")))?;
        if !protected.is_dir() {
            return Err(SandboxHelperError::Setup(
                "Linux protected path masking currently requires directories".into(),
            ));
        }
        mount_bind(&mask, &protected).map_err(|error| {
            SandboxHelperError::Setup(format!("bind protected path mask: {error}"))
        })?;
        mount_remount(
            &protected,
            MountFlags::BIND
                | MountFlags::RDONLY
                | MountFlags::NODEV
                | MountFlags::NOEXEC
                | MountFlags::NOSUID,
            "",
        )
        .map_err(|error| {
            SandboxHelperError::Setup(format!("make protected path mask read-only: {error}"))
        })?;
    }
    fs::remove_dir(&mask)
        .map_err(|error| SandboxHelperError::Setup(format!("remove path mask source: {error}")))?;
    drop_linux_namespace_privileges()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn enter_linux_protected_namespace() -> Result<(), SandboxHelperError> {
    use nix::sched::{CloneFlags, unshare};
    use rustix::{
        mount::{MountPropagationFlags, mount_change},
        process::{getgid, getuid},
    };

    let uid = getuid().as_raw();
    let gid = getgid().as_raw();
    unshare(CloneFlags::CLONE_NEWUSER)
        .map_err(|error| SandboxHelperError::Setup(format!("unshare user namespace: {error}")))?;
    deny_linux_setgroups(Path::new("/proc/self/setgroups"))?;
    write_linux_proc_file(Path::new("/proc/self/uid_map"), &format!("0 {uid} 1\n"))
        .map_err(|error| SandboxHelperError::Setup(format!("map sandbox uid: {error}")))?;
    write_linux_proc_file(Path::new("/proc/self/gid_map"), &format!("0 {gid} 1\n"))
        .map_err(|error| SandboxHelperError::Setup(format!("map sandbox gid: {error}")))?;
    unshare(CloneFlags::CLONE_NEWNS)
        .map_err(|error| SandboxHelperError::Setup(format!("unshare mount namespace: {error}")))?;
    mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )
    .map_err(|error| SandboxHelperError::Setup(format!("isolate mount propagation: {error}")))
}

#[cfg(target_os = "linux")]
fn deny_linux_setgroups(path: &Path) -> Result<(), SandboxHelperError> {
    if !path.exists() {
        return Ok(());
    }
    let state = fs::read_to_string(path)
        .map_err(|error| SandboxHelperError::Setup(format!("read setgroups state: {error}")))?;
    if !setgroups_write_required(&state)? {
        return Ok(());
    }
    if let Err(error) = write_linux_proc_file(path, "deny") {
        let state = fs::read_to_string(path).map_err(|read_error| {
            SandboxHelperError::Setup(format!(
                "deny setgroups: {error}; read resulting state: {read_error}"
            ))
        })?;
        if !setgroups_write_required(&state)? {
            return Ok(());
        }
        return Err(SandboxHelperError::Setup(format!(
            "deny setgroups: {error}"
        )));
    }
    let state = fs::read_to_string(path).map_err(|error| {
        SandboxHelperError::Setup(format!("verify denied setgroups state: {error}"))
    })?;
    if setgroups_write_required(&state)? {
        return Err(SandboxHelperError::Setup(
            "setgroups remained allowed after denial".into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn write_linux_proc_file(path: &Path, content: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.write_all(content.as_bytes())
}

#[cfg(target_os = "linux")]
fn setgroups_write_required(state: &str) -> Result<bool, SandboxHelperError> {
    match state.trim() {
        "allow" => Ok(true),
        "deny" => Ok(false),
        state => Err(SandboxHelperError::Setup(format!(
            "unsupported setgroups state {state:?}"
        ))),
    }
}

#[cfg(target_os = "linux")]
fn drop_linux_namespace_privileges() -> Result<(), SandboxHelperError> {
    use capctl::{
        caps::{CapState, ambient, bounding},
        prctl::{Secbits, get_securebits, set_no_new_privs, set_securebits},
    };

    let mut securebits = get_securebits()
        .map_err(|error| SandboxHelperError::Setup(format!("read securebits: {error}")))?;
    securebits.remove(Secbits::KEEP_CAPS);
    securebits.insert(
        Secbits::NOROOT
            | Secbits::NOROOT_LOCKED
            | Secbits::NO_SETUID_FIXUP
            | Secbits::NO_SETUID_FIXUP_LOCKED
            | Secbits::KEEP_CAPS_LOCKED
            | Secbits::NO_CAP_AMBIENT_RAISE
            | Secbits::NO_CAP_AMBIENT_RAISE_LOCKED,
    );
    set_securebits(securebits)
        .map_err(|error| SandboxHelperError::Setup(format!("lock securebits: {error}")))?;
    set_no_new_privs()
        .map_err(|error| SandboxHelperError::Setup(format!("set no-new-privileges: {error}")))?;
    ambient::clear().map_err(|error| {
        SandboxHelperError::Setup(format!("clear ambient capabilities: {error}"))
    })?;
    bounding::clear().map_err(|error| {
        SandboxHelperError::Setup(format!("clear bounding capabilities: {error}"))
    })?;
    CapState::empty().set_current().map_err(|error| {
        SandboxHelperError::Setup(format!("clear namespace capabilities: {error}"))
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn native_command(_job: &SandboxJob) -> Result<Command, SandboxHelperError> {
    Err(SandboxHelperError::Setup(
        "native sandboxing is unsupported on this platform".into(),
    ))
}

#[cfg(target_os = "windows")]
pub(super) struct WindowsProfileGuard(Option<AppContainerProfile>);

#[cfg(target_os = "windows")]
pub(super) struct WindowsTemporaryGuard(Option<PathBuf>);

#[cfg(target_os = "windows")]
pub(super) struct WindowsProtectedAclGuard {
    icacls: PathBuf,
    sid: String,
    paths: Vec<PathBuf>,
}

#[cfg(target_os = "windows")]
impl WindowsProfileGuard {
    fn remove(&mut self) -> Result<(), SandboxHelperError> {
        if let Some(profile) = self.0.take()
            && let Err(error) = profile.clone().delete()
        {
            self.0 = Some(profile);
            return Err(SandboxHelperError::Execution(format!(
                "profile cleanup: {error}"
            )));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl WindowsTemporaryGuard {
    fn create(job: &SandboxJob, package: &AppContainerSid) -> Result<Self, SandboxHelperError> {
        let root = job.temporary_root.as_ref().ok_or_else(|| {
            SandboxHelperError::Setup("authenticated Windows temporary root is absent".into())
        })?;
        let root = fs::canonicalize(root).map_err(|error| {
            SandboxHelperError::Setup(format!("Windows temporary root: {error}"))
        })?;
        if !root.is_dir() {
            return Err(SandboxHelperError::Setup(
                "Windows temporary root is not a directory".into(),
            ));
        }
        let requested = root.join(format!("colossus-sandbox-{}", job.job_id));
        fs::create_dir(&requested).map_err(|error| {
            SandboxHelperError::Setup(format!(
                "create Windows sandbox temporary directory: {error}"
            ))
        })?;
        let mut guard = Self(Some(requested.clone()));
        let temporary = fs::canonicalize(&requested).map_err(|error| {
            SandboxHelperError::Setup(format!("Windows sandbox temporary directory: {error}"))
        })?;
        if temporary.parent() != Some(root.as_path()) {
            return Err(SandboxHelperError::Setup(
                "Windows sandbox temporary directory escaped its authenticated root".into(),
            ));
        }
        guard.0 = Some(temporary.clone());
        acl::grant_to_package(
            ResourcePath::Directory(temporary),
            package,
            AccessMask(0x0012_0089 | 0x0012_0116 | 0x0012_00A0),
        )
        .map_err(|error| SandboxHelperError::Setup(format!("sandbox temp ACL: {error}")))?;
        Ok(guard)
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("temporary directory is present")
    }

    fn remove(&mut self) -> Result<(), SandboxHelperError> {
        if let Some(path) = self.0.take()
            && let Err(error) = fs::remove_dir_all(&path)
        {
            let message = format!(
                "remove Windows sandbox temporary directory {}: {error}",
                path.display()
            );
            self.0 = Some(path);
            return Err(SandboxHelperError::Execution(message));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl WindowsProtectedAclGuard {
    fn create(
        system_root: &Path,
        package: &AppContainerSid,
        paths: &[String],
    ) -> Result<Self, SandboxHelperError> {
        let icacls = fs::canonicalize(system_root.join("System32").join("icacls.exe"))
            .map_err(|error| SandboxHelperError::Setup(format!("Windows icacls: {error}")))?;
        let sid = package.as_string().to_owned();
        let mut protected = paths
            .iter()
            .map(fs::canonicalize)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| SandboxHelperError::Setup(format!("protected path: {error}")))?;
        protected.sort();
        protected.dedup();
        let mut guard = Self {
            icacls,
            sid,
            paths: Vec::new(),
        };
        for path in protected {
            let inheritance = if path.is_dir() { "(OI)(CI)F" } else { "F" };
            let trustee = format!("*{}:{inheritance}", guard.sid);
            let output = Command::new(&guard.icacls)
                .env_clear()
                .arg(&path)
                .arg("/deny")
                .arg(trustee)
                .arg("/Q")
                .output()
                .map_err(|error| {
                    SandboxHelperError::Setup(format!("protect AppContainer path: {error}"))
                })?;
            if !output.status.success() {
                return Err(SandboxHelperError::Setup(format!(
                    "protect AppContainer path {} failed",
                    path.display()
                )));
            }
            guard.paths.push(path);
        }
        Ok(guard)
    }

    fn remove(&mut self) -> Result<(), SandboxHelperError> {
        while let Some(path) = self.paths.pop() {
            let output = Command::new(&self.icacls)
                .env_clear()
                .arg(&path)
                .arg("/remove:d")
                .arg(format!("*{}", self.sid))
                .arg("/Q")
                .output()
                .map_err(|error| {
                    SandboxHelperError::Execution(format!(
                        "remove protected AppContainer ACL: {error}"
                    ))
                })?;
            if !output.status.success() {
                self.paths.push(path.clone());
                return Err(SandboxHelperError::Execution(format!(
                    "remove protected AppContainer ACL {} failed",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub(super) fn collect_windows_acl_targets(
    root: &Path,
    mask: u32,
    targets: &mut BTreeMap<PathBuf, u32>,
) -> Result<(), SandboxHelperError> {
    use std::os::windows::fs::MetadataExt as _;

    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| SandboxHelperError::Setup(format!("grant target: {error}")))?;
        if metadata.file_type().is_symlink()
            || metadata.file_attributes() & WINDOWS_REPARSE_POINT_ATTRIBUTE != 0
        {
            return Err(SandboxHelperError::Setup(format!(
                "Windows filesystem grant contains a reparse point: {}",
                path.display()
            )));
        }
        let canonical = fs::canonicalize(&path)
            .map_err(|error| SandboxHelperError::Setup(format!("grant target: {error}")))?;
        if !canonical.starts_with(root) {
            return Err(SandboxHelperError::Setup(format!(
                "Windows filesystem grant escaped its canonical root: {}",
                canonical.display()
            )));
        }
        if !targets.contains_key(&canonical) && targets.len() >= MAX_WINDOWS_ACL_TARGETS {
            return Err(SandboxHelperError::Setup(format!(
                "Windows filesystem grants exceed {MAX_WINDOWS_ACL_TARGETS} ACL targets"
            )));
        }
        targets
            .entry(canonical)
            .and_modify(|combined| *combined |= mask)
            .or_insert(mask);
        if metadata.is_dir() {
            let entries = fs::read_dir(&path).map_err(|error| {
                SandboxHelperError::Setup(format!("enumerate grant target: {error}"))
            })?;
            for entry in entries {
                pending.push(
                    entry
                        .map_err(|error| {
                            SandboxHelperError::Setup(format!("enumerate grant target: {error}"))
                        })?
                        .path(),
                );
            }
        } else if !metadata.is_file() {
            return Err(SandboxHelperError::Setup(format!(
                "Windows filesystem grant is not a regular file or directory: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
impl Drop for WindowsProfileGuard {
    fn drop(&mut self) {
        if let Some(profile) = self.0.take() {
            let _ = profile.delete();
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsTemporaryGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsProtectedAclGuard {
    fn drop(&mut self) {
        while let Some(path) = self.paths.pop() {
            let _ = Command::new(&self.icacls)
                .env_clear()
                .arg(path)
                .arg("/remove:d")
                .arg(format!("*{}", self.sid))
                .arg("/Q")
                .output();
        }
    }
}

#[cfg(target_os = "windows")]
pub(super) fn supervise_windows_job(
    job: &SandboxJob,
    backend: String,
    control: Option<&HelperControl>,
) -> Result<SandboxJobResult, SandboxHelperError> {
    let networked = !job.obligations.network_destinations.is_empty();
    if networked != job.proxy_port.is_some() || networked != job.proxy_credential.is_some() {
        return Err(SandboxHelperError::Setup(
            "windows_job network destinations require a paired authenticated proxy".into(),
        ));
    }
    let profile_name = format!("colossus.sandbox.{}", job.job_id.replace('-', ""));
    let profile = AppContainerProfile::ensure(
        &profile_name,
        "Colossus sandbox",
        Some("Ephemeral Colossus process isolation profile"),
    )
    .map_err(|error| SandboxHelperError::Setup(format!("AppContainer profile: {error}")))?;
    let mut profile = WindowsProfileGuard(Some(profile));
    let package = &profile.0.as_ref().expect("profile is present").sid;
    let mut workspace_acl = if let Some(expected) = &job.workspace_identity {
        if !job
            .obligations
            .filesystem
            .iter()
            .any(|grant| grant.mode == "write" && Path::new(&grant.root) == job.process.cwd)
        {
            return Err(SandboxHelperError::InvalidJob(
                "missing writable workspace grant".into(),
            ));
        }
        let pin = colossus_windows_native::BoundPath::open_stable_directory(&job.process.cwd)
            .map_err(|e| SandboxHelperError::Setup(e.to_string()))?;
        let identity = colossus_home::detect_workspace_identity(pin.canonical_path())
            .map_err(|e| SandboxHelperError::Setup(e.to_string()))?;
        if identity.sha256() != expected {
            return Err(SandboxHelperError::Setup(
                "workspace directory was replaced".into(),
            ));
        }
        Some(
            colossus_windows_native::WorkspacePackageAccess::open(
                pin,
                package.as_string(),
                MAX_WINDOWS_ACL_TARGETS,
            )
            .map_err(|e| SandboxHelperError::Setup(format!("admit workspace package: {e}")))?,
        )
    } else {
        None
    };
    let result = run_windows_job(job, backend, control, package);
    if let Some(workspace_acl) = &mut workspace_acl {
        workspace_acl
            .close()
            .map_err(|e| SandboxHelperError::Execution(format!("retire workspace package: {e}")))?;
    }
    profile.remove()?;
    result
}

#[cfg(target_os = "windows")]
fn run_windows_job(
    job: &SandboxJob,
    backend: String,
    control: Option<&HelperControl>,
    package: &AppContainerSid,
) -> Result<SandboxJobResult, SandboxHelperError> {
    let system_root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("WINDIR"))
        .map_err(|_| SandboxHelperError::Setup("Windows system root is unavailable".into()))?;
    let canonical_system_root = fs::canonicalize(&system_root)
        .map_err(|error| SandboxHelperError::Setup(format!("Windows system root: {error}")))?;
    let local_app_data = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
        SandboxHelperError::Setup("Windows local app-data root is unavailable".into())
    })?;
    let local_app_data = fs::canonicalize(local_app_data).map_err(|error| {
        SandboxHelperError::Setup(format!("Windows local app-data root: {error}"))
    })?;
    let mut grants = BTreeMap::<PathBuf, u32>::new();
    for grant in &job.obligations.filesystem {
        if job.workspace_identity.is_some() {
            match grant.mode.as_str() {
                "write" if Path::new(&grant.root) == job.process.cwd => continue,
                // Run-owned jobs may launch admitted programs already accessible to an
                // AppContainer. Never add a job SID to the host's installed binaries.
                "execute" => continue,
                _ => {
                    return Err(SandboxHelperError::InvalidJob(
                        "unexpected filesystem grant in isolated workspace".into(),
                    ));
                }
            }
        }
        let root = fs::canonicalize(&grant.root)
            .map_err(|error| SandboxHelperError::Setup(format!("grant root: {error}")))?;
        if grant.mode == "execute" && root.starts_with(&canonical_system_root) {
            // Windows grants AppContainers read/execute access to operating-system binaries.
            // Avoid mutating protected System32 ACLs while retaining the exact executable
            // identity check performed before the helper is invoked.
            continue;
        }
        let mask = match grant.mode.as_str() {
            "execute" => 0x0012_0089 | 0x0012_00A0,
            "write" => 0x0012_0089 | 0x0012_0116 | 0x0012_00A0,
            "read" | "metadata" => 0x0012_0089 | 0x0012_00A0,
            other => {
                return Err(SandboxHelperError::Setup(format!(
                    "unsupported Windows filesystem grant mode {other}"
                )));
            }
        };
        grants
            .entry(root)
            .and_modify(|combined| *combined |= mask)
            .or_insert(mask);
    }
    let mut acl_targets = BTreeMap::<PathBuf, u32>::new();
    for (root, mask) in grants {
        collect_windows_acl_targets(&root, mask, &mut acl_targets)?;
    }
    for (path, mask) in acl_targets {
        let metadata = fs::metadata(&path)
            .map_err(|error| SandboxHelperError::Setup(format!("grant target: {error}")))?;
        let resource = if metadata.is_dir() {
            ResourcePath::Directory(path.clone())
        } else if metadata.is_file() {
            ResourcePath::File(path.clone())
        } else {
            return Err(SandboxHelperError::Setup(format!(
                "Windows filesystem grant is not a regular file or directory: {}",
                path.display()
            )));
        };
        acl::grant_to_package(resource, package, AccessMask(mask)).map_err(|error| {
            SandboxHelperError::Setup(format!("AppContainer ACL {}: {error}", path.display()))
        })?;
    }
    let mut protected_acl = WindowsProtectedAclGuard::create(
        &canonical_system_root,
        package,
        &job.obligations.protected_filesystem,
    )?;

    let mut temporary = if job.workspace_identity.is_some() {
        None
    } else {
        Some(WindowsTemporaryGuard::create(job, package)?)
    };
    let mut environment = job.process.environment.clone();
    for reserved in [
        "systemroot",
        "windir",
        "comspec",
        "path",
        "pathext",
        "localappdata",
        "temp",
        "tmp",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ] {
        if environment
            .keys()
            .any(|name| name.eq_ignore_ascii_case(reserved))
        {
            return Err(SandboxHelperError::Setup(format!(
                "Windows sandbox environment name {reserved} is reserved"
            )));
        }
    }
    environment.insert("SystemRoot".into(), system_root.clone());
    environment.insert("WINDIR".into(), system_root.clone());
    environment.insert(
        "ComSpec".into(),
        Path::new(&system_root)
            .join("System32")
            .join("cmd.exe")
            .display()
            .to_string(),
    );
    environment.insert(
        "PATH".into(),
        Path::new(&system_root)
            .join("System32")
            .display()
            .to_string(),
    );
    environment.insert("PATHEXT".into(), ".COM;.EXE;.BAT;.CMD".into());
    environment.insert("LOCALAPPDATA".into(), windows_process_path(&local_app_data));
    if let Some(temporary) = &temporary {
        environment.insert("TEMP".into(), windows_process_path(temporary.path()));
        environment.insert("TMP".into(), windows_process_path(temporary.path()));
    } else {
        for name in ["HOME", "USERPROFILE", "LOCALAPPDATA", "TEMP", "TMP"] {
            environment.insert(name.into(), windows_process_path(&job.process.cwd));
        }
    }
    if let Some(port) = job.proxy_port {
        let proxy = authenticated_proxy_url(port, job.proxy_credential.as_deref());
        environment.insert("HTTP_PROXY".into(), proxy.clone());
        environment.insert("HTTPS_PROXY".into(), proxy.clone());
        environment.insert("ALL_PROXY".into(), proxy);
        environment.insert("NO_PROXY".into(), String::new());
    }

    let loopback = if job.proxy_port.is_some() {
        Some(LoopbackExemptionGuard::new(package).map_err(|error| {
            SandboxHelperError::Setup(format!("AppContainer loopback exemption: {error}"))
        })?)
    } else {
        None
    };

    let executable = fs::canonicalize(&job.executable)
        .map_err(|error| SandboxHelperError::Setup(format!("executable: {error}")))?;
    let cwd = fs::canonicalize(&job.process.cwd)
        .map_err(|error| SandboxHelperError::Setup(format!("cwd: {error}")))?;
    let request = WindowsSpawnRequest {
        executable,
        arguments: job.process.args.clone(),
        cwd,
        environment,
        appcontainer_sid: package.as_string().into(),
        max_processes: job.obligations.max_processes,
        max_memory_bytes: job.obligations.max_memory_bytes,
        proxy_port: job.proxy_port,
        network_filter_id: job
            .proxy_port
            .map(|_| {
                Uuid::parse_str(&job.job_id)
                    .map(|id| id.as_u128())
                    .map_err(|error| SandboxHelperError::Setup(error.to_string()))
            })
            .transpose()?,
    };
    if let Some(result) = prelaunch_terminal(job, control) {
        return Ok(result);
    }
    let mut child = colossus_windows_process::spawn(&request)
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SandboxHelperError::Execution("child stdout is absent".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SandboxHelperError::Execution("child stderr is absent".into()))?;
    let output_limit = usize::try_from(job.obligations.max_output_bytes).unwrap_or(usize::MAX);
    let capture_limit =
        process_capture_limit(output_limit, process_result_reserve(&job.obligations));
    let state = Arc::new(Mutex::new(CaptureState {
        remaining: capture_limit,
        ..CaptureState::default()
    }));
    let stdout_handle = capture(stdout, Arc::clone(&state), CaptureStream::Stdout);
    let stderr_handle = capture(stderr, Arc::clone(&state), CaptureStream::Stderr);
    let pipe = child
        .stdin
        .take()
        .ok_or_else(|| SandboxHelperError::Execution("child stdin is absent".into()))?;
    let input = job
        .process
        .stdin_base64
        .as_ref()
        .map(|encoded| BASE64.decode(encoded))
        .transpose()
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))?
        .unwrap_or_default();
    let mut completion = job
        .process
        .stdin_completion
        .as_ref()
        .map(StdinCompletionMonitor::new);
    let mut stdin = ProtocolStdin::new(pipe, input, completion.is_some());
    let started = Instant::now();
    let timeout = Duration::from_millis(job.remaining_timeout_ms());
    let mut timed_out = false;
    let mut resource_limit_exceeded = None;
    let mut output_cursor = OutputCursor::default();
    let mut stream_error = control.filter(|_| job.streaming).and_then(|control| {
        control
            .emit(ProcessFrame::Started {
                deadline_ms: u64::try_from(job.deadline_unix_ms.unwrap_or_default())
                    .unwrap_or_default(),
                timeout_ms: job.remaining_timeout_ms(),
                max_output_bytes: job.obligations.max_output_bytes,
            })
            .err()
    });
    let mut stopped = false;
    let exit_code = loop {
        if let Some(code) = child
            .wait_timeout(Duration::from_millis(10))
            .map_err(|error| SandboxHelperError::Execution(error.to_string()))?
        {
            if resource_limit_exceeded.is_none() {
                resource_limit_exceeded = windows_resource_limit(&child)?;
            }
            break code;
        }
        if let Some(control) = control.filter(|_| job.streaming) {
            let captured = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stream_error.is_none() {
                stream_error = output_cursor
                    .emit(&captured, control, job.proxy_credential.as_deref(), false)
                    .err();
            }
        }
        if control.is_some_and(HelperControl::is_cancelled) || stream_error.is_some() {
            stopped = true;
            child
                .terminate(0xC000_013A)
                .map_err(|error| SandboxHelperError::Execution(error.to_string()))?;
            break wait_for_windows_termination(&child)?;
        }
        if let Some(completion) = completion.as_mut() {
            let action = {
                let state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                completion.observe(&state.stdout, state.truncated)
            };
            stdin.apply(action);
        }
        if let Some(limit) = windows_resource_limit(&child)? {
            resource_limit_exceeded = Some(limit);
            child
                .terminate(0xC000_0044)
                .map_err(|error| SandboxHelperError::Execution(error.to_string()))?;
            break wait_for_windows_termination(&child)?;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            child
                .terminate(0xC000_013A)
                .map_err(|error| SandboxHelperError::Execution(error.to_string()))?;
            break wait_for_windows_termination(&child)?;
        }
    };
    // Descendants can retain the captured pipes after their leader exits.
    // Drain the exact Job before joining readers or releasing its isolation.
    drain_windows_job_descendants(&child)?;
    stdin.finish();
    stdout_handle
        .join()
        .map_err(|_| SandboxHelperError::Execution("stdout capture panicked".into()))??;
    stderr_handle
        .join()
        .map_err(|_| SandboxHelperError::Execution("stderr capture panicked".into()))??;
    let state = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(error) = stream_error {
        return Err(error);
    }
    if let Some(control) = control.filter(|_| job.streaming) {
        while !output_cursor.exhausted(&state) {
            output_cursor.emit(&state, control, job.proxy_credential.as_deref(), true)?;
        }
    }
    let stdout = redact_proxy_credential(&state.stdout, job.proxy_credential.as_deref());
    let stderr = redact_proxy_credential(&state.stderr, job.proxy_credential.as_deref());
    let result = SandboxJobResult {
        backend,
        exit_code: Some(i32::from_ne_bytes(exit_code.to_ne_bytes())),
        success: exit_code == 0 && !timed_out && resource_limit_exceeded.is_none() && !stopped,
        timed_out,
        stopped,
        resource_limit_exceeded,
        output_truncated: state.truncated,
        stdout_base64: BASE64.encode(stdout),
        stderr_base64: BASE64.encode(stderr),
        observed_origins: Vec::new(),
    };
    drop(state);
    drop(child);
    drop(loopback);
    if let Some(temporary) = &mut temporary {
        temporary.remove()?;
    }
    protected_acl.remove()?;
    Ok(result)
}

#[cfg(target_os = "windows")]
pub(super) fn windows_process_path(path: &Path) -> String {
    colossus_windows_process::compatible_process_path(path)
        .display()
        .to_string()
}

#[cfg(target_os = "windows")]
pub(super) fn windows_resource_limit(
    child: &colossus_windows_process::SandboxedChild,
) -> Result<Option<String>, SandboxHelperError> {
    child
        .resource_limit_violation()
        .map(|limit| {
            limit.map(|limit| match limit {
                ResourceLimitViolation::Memory => "memory".into(),
                ResourceLimitViolation::ProcessCount => "process-count".into(),
            })
        })
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))
}

#[cfg(target_os = "windows")]
pub(super) fn drain_windows_job_descendants(
    child: &colossus_windows_process::SandboxedChild,
) -> Result<(), SandboxHelperError> {
    if !child
        .wait_tree_timeout(Duration::ZERO)
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))?
    {
        child
            .terminate(0xC000_013A)
            .map_err(|error| SandboxHelperError::Execution(error.to_string()))?;
        wait_for_windows_termination(child)?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(super) fn wait_for_windows_termination(
    child: &colossus_windows_process::SandboxedChild,
) -> Result<u32, SandboxHelperError> {
    let cleanup = Duration::from_secs(5);
    let started = Instant::now();
    // The process handle and Job accounting are separate observations. Wait for
    // both within one cleanup budget rather than requiring an instantaneous exit
    // code at the point the Job first reports zero active processes.
    let code = child
        .wait_timeout(cleanup)
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))?
        .ok_or_else(|| {
            SandboxHelperError::Execution(
                "Windows Job leader did not signal exit within the cleanup deadline".into(),
            )
        })?;
    if !child
        .wait_tree_timeout(cleanup.saturating_sub(started.elapsed()))
        .map_err(|error| SandboxHelperError::Execution(error.to_string()))?
    {
        return Err(SandboxHelperError::Execution(
            "Windows Job Object still contained processes at the cleanup deadline".into(),
        ));
    }
    Ok(code)
}

#[cfg(target_os = "macos")]
pub(super) fn native_runtime_paths() -> Vec<&'static Path> {
    [
        "/System/Library",
        "/usr/lib",
        "/Library/Apple/usr/lib",
        "/dev/null",
        "/dev/urandom",
    ]
    .into_iter()
    .map(Path::new)
    .collect()
}

#[cfg(target_os = "linux")]
pub(super) fn native_runtime_paths() -> Vec<&'static Path> {
    [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/dev/null",
        "/dev/urandom",
    ]
    .into_iter()
    .map(Path::new)
    .collect()
}

pub(super) fn prelaunch_terminal(
    job: &SandboxJob,
    control: Option<&HelperControl>,
) -> Option<SandboxJobResult> {
    let stopped = control.is_some_and(HelperControl::is_cancelled);
    let timed_out = job.remaining_timeout_ms() == 0;
    (stopped || timed_out).then(|| SandboxJobResult {
        backend: job.obligations.sandbox_backend.clone(),
        exit_code: None,
        success: false,
        timed_out,
        stopped,
        resource_limit_exceeded: None,
        output_truncated: false,
        stdout_base64: String::new(),
        stderr_base64: String::new(),
        observed_origins: Vec::new(),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::{setgroups_write_required, write_linux_proc_file};

    #[test]
    fn setgroups_mapping_only_writes_for_allow_state() {
        assert!(setgroups_write_required("allow\n").expect("allow state"));
        assert!(!setgroups_write_required("deny\n").expect("deny state"));
        assert!(setgroups_write_required("unexpected\n").is_err());
    }

    #[test]
    fn proc_mapping_writer_opens_existing_files_without_creating_them() {
        let directory = tempfile::tempdir().expect("tempdir");
        let existing = directory.path().join("existing");
        std::fs::File::create(&existing).expect("existing file");
        write_linux_proc_file(&existing, "deny").expect("write existing file");
        assert_eq!(
            std::fs::read_to_string(&existing).expect("contents"),
            "deny"
        );

        let missing = directory.path().join("missing");
        assert!(write_linux_proc_file(&missing, "deny").is_err());
        assert!(!missing.exists());
    }
}
