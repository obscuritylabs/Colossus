//! Project transfer endpoints use the admitted parent directory throughout I/O.
use super::*;
use std::{cell::Cell, future::Future};

tokio::task_local! {
    static PROJECT_VERSION: Cell<Option<[u8; 32]>>;
}

/// Capture a project file version from the exact permit-bearing file handle.
/// This private side channel avoids putting filesystem identity in released
/// data. The run owner only retains it after release and transfer confirmation.
pub async fn with_project_file_version<F: Future>(effect: F) -> (F::Output, Option<[u8; 32]>) {
    PROJECT_VERSION
        .scope(Cell::new(None), async {
            let output = effect.await;
            (output, PROJECT_VERSION.with(Cell::take))
        })
        .await
}

fn identity(file: &fs::File) -> Result<[u8; 32], ExecutionError> {
    let mut digest = Sha256::new();
    digest.update(b"colossus-project-version-v1");
    let metadata = file.metadata().map_err(adapter_failure)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        digest.update(metadata.dev().to_be_bytes());
        digest.update(metadata.ino().to_be_bytes());
        digest.update(metadata.uid().to_be_bytes());
        digest.update(metadata.gid().to_be_bytes());
        digest.update(metadata.mode().to_be_bytes());
    }
    #[cfg(windows)]
    {
        let id = colossus_windows_native::FileIdentity::of(file).map_err(adapter_failure)?;
        digest.update(id.volume_serial_number.to_be_bytes());
        digest.update(id.file_id);
        digest.update([u8::from(metadata.permissions().readonly())]);
    }
    Ok(digest.finalize().into())
}

fn observe(file: &fs::File, bytes: &[u8]) -> Result<(), ExecutionError> {
    let mut digest = Sha256::new();
    digest.update(identity(file)?);
    digest.update(bytes);
    let generation = digest.finalize().into();
    PROJECT_VERSION
        .try_with(|slot| slot.set(Some(generation)))
        .map_err(|_| adapter_failure("workspace transfer version scope is absent"))
}

fn conflict() -> ExecutionError {
    ExecutionError::Recoverable {
        code: "workspace_publication_conflict".into(),
        message: "workspace publication conflict".into(),
        http_status: None,
        retry_after_ms: None,
    }
}

// Reopen after approval and staging, immediately before the atomic rename.
// This detects intervening edits but is not a filesystem compare-and-swap
// against a writer racing the final verification and rename.
fn check_update(
    directory: &Directory,
    leaf: &std::ffi::OsStr,
    staged: &fs::File,
    expected: &str,
    protected: &ProtectedFilesystemSnapshot,
) -> Result<(), ExecutionError> {
    let current = directory.open_file(leaf).map_err(|_| conflict())?;
    let metadata = current.metadata().map_err(adapter_failure)?;
    if !metadata.is_file() || metadata.len() > WORKSPACE_TRANSFER_LIMIT as u64 {
        return Err(conflict());
    }
    protected.check_file(&current)?;
    let original = identity(&current)?;
    let mut digest = Sha256::new();
    digest.update(original);
    let size = std::io::copy(
        &mut current.take(WORKSPACE_TRANSFER_LIMIT as u64 + 1),
        &mut digest,
    )
    .map_err(adapter_failure)?;
    if size != metadata.len() || hex::encode(digest.finalize()) != expected {
        return Err(conflict());
    }
    // Hashing can take time. Reopen the name as well as checking the bytes
    // of the handle, in case an editor saved via replacement during the read.
    let latest = directory.open_file(leaf).map_err(|_| conflict())?;
    let fresh = latest.metadata().map_err(adapter_failure)?;
    if identity(&latest)? != original
        || fresh.len() != size
        || fresh.modified().ok() != metadata.modified().ok()
    {
        return Err(conflict());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let mode = fresh.mode() & 0o777;
        let replacement = staged.metadata().map_err(adapter_failure)?;
        if replacement.uid() != fresh.uid()
            || (mode & 0o070 != 0 && replacement.gid() != fresh.gid())
            || mode & 0o400 == 0
        {
            return Err(conflict());
        }
        // Only retain ordinary permissions from the trusted destination.
        // Never propagate special bits from either the source or scratch.
        staged
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(adapter_failure)?;
        if staged.metadata().map_err(adapter_failure)?.mode() & 0o7777 != mode {
            return Err(conflict());
        }
    }
    #[cfg(windows)]
    let _ = staged;
    Ok(())
}

pub(super) fn execute(
    target: &Path,
    request: &EffectRequest,
    limit: usize,
    protected: &ProtectedFilesystemSnapshot,
) -> Result<QuarantinedEffectResult, ExecutionError> {
    if PROJECT_VERSION.try_with(Cell::get).ok() != Some(None) {
        return Err(adapter_failure(
            "project transfer requires a fresh version scope",
        ));
    }
    let parent = target
        .parent()
        .ok_or_else(|| adapter_failure("workspace transfer parent missing"))?;
    let leaf = target
        .file_name()
        .ok_or_else(|| adapter_failure("workspace transfer filename missing"))?;
    let directory = Directory::open(parent).map_err(adapter_failure)?;
    let file = match directory.open_file(leaf) {
        Ok(file) => {
            if !file.metadata().map_err(adapter_failure)?.is_file() {
                return Err(adapter_failure(
                    "workspace transfer requires a regular file",
                ));
            }
            protected.check_file(&file)?;
            Some(file)
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && request.action == "filesystem.write" =>
        {
            None
        }
        Err(error) => return Err(adapter_failure(error)),
    };
    if request.action == "filesystem.read" {
        let file = file.ok_or_else(|| adapter_failure("workspace transfer source missing"))?;
        let mut bytes = Vec::new();
        (&file)
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(adapter_failure)?;
        if bytes.len() > limit {
            return Err(adapter_failure("file exceeds the permitted output bound"));
        }
        directory.verify(parent)?;
        observe(&file, &bytes)?;
        return Ok(QuarantinedEffectResult {
            media_type: "application/octet-stream".into(),
            bytes,
            effect_succeeded: true,
        });
    }
    let (bytes, create, receipt) = prepare_transfer(&request.content, limit)?;
    if create == file.is_some() || (create && request.content.get("base_version").is_some()) {
        return Err(conflict());
    }
    drop(file);
    directory.verify(parent)?;
    let committed = publication::publish(&directory.0, leaf, &bytes, create, |staged| {
        directory.verify(parent)?;
        if !create {
            let expected = request.content["base_version"]
                .as_str()
                .ok_or_else(conflict)?;
            check_update(&directory, leaf, staged, expected, protected)?;
        }
        Ok(())
    })?;
    directory
        .verify(parent)
        .map_err(|_| code_workspace::unconfirmed_write())?;
    observe(&committed, &bytes).map_err(|_| code_workspace::unconfirmed_write())?;
    Ok(receipt)
}

#[cfg(unix)]
struct Directory(fs::File);

#[cfg(unix)]
impl Directory {
    fn open(parent: &Path) -> std::io::Result<Self> {
        use rustix::fs::{Mode, OFlags, open, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut directory = open("/", flags, Mode::empty())?;
        for part in parent
            .strip_prefix("/")
            .map_err(std::io::Error::other)?
            .components()
        {
            let std::path::Component::Normal(name) = part else {
                return Err(std::io::Error::other("invalid workspace transfer parent"));
            };
            directory = openat(&directory, name, flags, Mode::empty())?;
        }
        Ok(Self(directory.into()))
    }

    fn open_file(&self, leaf: &std::ffi::OsStr) -> std::io::Result<fs::File> {
        use rustix::fs::{Mode, OFlags, openat};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(openat(&self.0, leaf, flags, Mode::empty())?.into())
    }

    fn verify(&self, parent: &Path) -> Result<(), ExecutionError> {
        use std::os::unix::fs::MetadataExt as _;
        let original = self.0.metadata().map_err(adapter_failure)?;
        let current = Self::open(parent)
            .and_then(|d| d.0.metadata())
            .map_err(adapter_failure)?;
        if original.dev() == current.dev() && original.ino() == current.ino() {
            Ok(())
        } else {
            Err(adapter_failure("workspace transfer parent changed"))
        }
    }
}

#[cfg(windows)]
struct Directory(colossus_windows_native::BoundPath);

#[cfg(windows)]
impl Directory {
    fn open(parent: &Path) -> Result<Self, colossus_windows_native::WindowsNativeError> {
        colossus_windows_native::BoundPath::open_stable_directory(parent).map(Self)
    }

    fn open_file(&self, leaf: &std::ffi::OsStr) -> std::io::Result<fs::File> {
        publication::open_file(&self.0, leaf)
    }

    fn verify(&self, _: &Path) -> Result<(), ExecutionError> {
        self.0.revalidate().map_err(adapter_failure)
    }
}

#[cfg(all(unix, test))]
#[test]
fn project_updates_keep_only_the_checked_ordinary_mode() {
    use std::os::unix::fs::PermissionsExt as _;

    let project = tempfile::tempdir().unwrap();
    let parent = project.path().canonicalize().unwrap();
    let directory = Directory::open(&parent).unwrap();
    let leaf = std::ffi::OsStr::new("script");
    let path = parent.join(leaf);
    let protected = ProtectedFilesystem::default().snapshot().unwrap();
    fs::write(&path, b"original").unwrap();
    let baseline = || {
        let current = directory.open_file(leaf).unwrap();
        let mut digest = Sha256::new();
        digest.update(identity(&current).unwrap());
        digest.update(b"original");
        hex::encode(digest.finalize())
    };
    let update = |expected: &str| {
        publication::publish(&directory.0, leaf, b"new", false, |staged| {
            check_update(&directory, leaf, staged, expected, &protected)
        })
    };
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let stale = baseline();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(matches!(
        update(&stale),
        Err(ExecutionError::Recoverable { .. })
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    for mode in [0o640, 0o751, 0o4755] {
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        update(&baseline()).unwrap();
        let saved = fs::metadata(&path).unwrap().permissions();
        assert_eq!(saved.mode() & 0o7777, mode & 0o777);
    }
}

#[cfg(all(unix, test))]
#[test]
fn previously_bound_parent_never_redirects_a_publication() {
    let project = tempfile::tempdir().unwrap();
    let parent = project.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&parent).unwrap();
    let directory = Directory::open(&parent).unwrap();
    let original = parent.with_file_name("original");
    fs::rename(&parent, &original).unwrap();
    fs::create_dir(&parent).unwrap();
    assert!(directory.verify(&parent).is_err());
    publication::publish(
        &directory.0,
        std::ffi::OsStr::new("receipt"),
        b"bound",
        true,
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(fs::read(original.join("receipt")).unwrap(), b"bound");
    assert!(!parent.join("receipt").exists());
}
