//! Project transfer endpoints use the admitted parent directory throughout I/O.
use super::*;

pub(super) fn execute(
    target: &Path,
    request: &EffectRequest,
    limit: usize,
    protected: &ProtectedFilesystemSnapshot,
) -> Result<QuarantinedEffectResult, ExecutionError> {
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
        file.take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(adapter_failure)?;
        if bytes.len() > limit {
            return Err(adapter_failure("file exceeds the permitted output bound"));
        }
        directory.verify(parent)?;
        return Ok(QuarantinedEffectResult {
            media_type: "application/octet-stream".into(),
            bytes,
            effect_succeeded: true,
        });
    }
    drop(file);
    let (bytes, create, receipt) = prepare_transfer(&request.content, limit)?;
    directory.verify(parent)?;
    directory.publish(leaf, &bytes, create)?;
    directory
        .verify(parent)
        .map_err(|_| code_workspace::unconfirmed_write())?;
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

    fn publish(
        &self,
        leaf: &std::ffi::OsStr,
        bytes: &[u8],
        create: bool,
    ) -> Result<(), ExecutionError> {
        publication::publish(&self.0, leaf, bytes, create)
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

    fn publish(
        &self,
        leaf: &std::ffi::OsStr,
        bytes: &[u8],
        create: bool,
    ) -> Result<(), ExecutionError> {
        publication::publish(&self.0, leaf, bytes, create)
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
    directory
        .publish(std::ffi::OsStr::new("receipt"), b"bound", true)
        .unwrap();
    assert_eq!(fs::read(original.join("receipt")).unwrap(), b"bound");
    assert!(!parent.join("receipt").exists());
}
