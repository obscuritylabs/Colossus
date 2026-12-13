//! Atomic Code Mode writes release a receipt only for the staged object and bytes.
use super::*;
use std::{ffi::OsStr, fs::File, io};

fn confirm(staged: &File, mut committed: File, expected: &[u8]) -> Result<(), ExecutionError> {
    let mut matches = || -> io::Result<bool> {
        #[cfg(windows)]
        let same = {
            use colossus_windows_native::FileIdentity;
            FileIdentity::of(staged).map_err(io::Error::other)?
                == FileIdentity::of(&committed).map_err(io::Error::other)?
        };
        #[cfg(unix)]
        let same = {
            use std::os::unix::fs::MetadataExt as _;
            let a = staged.metadata()?;
            let b = committed.metadata()?;
            a.dev() == b.dev() && a.ino() == b.ino()
        };
        if !same || committed.metadata()?.len() != expected.len() as u64 {
            return Ok(false);
        }
        let mut buf = [0_u8; 8192];
        for chunk in expected.chunks(buf.len()) {
            committed.read_exact(&mut buf[..chunk.len()])?;
            if &buf[..chunk.len()] != chunk {
                return Ok(false);
            }
        }
        Ok(committed.read(&mut buf[..1])? == 0)
    };
    if matches().unwrap_or(false) {
        Ok(())
    } else {
        Err(code_workspace::unconfirmed_write())
    }
}

#[cfg(unix)]
pub(crate) fn publish(
    parent: &File,
    leaf: &OsStr,
    bytes: &[u8],
    create: bool,
    before_commit: impl FnOnce(&File) -> Result<(), ExecutionError>,
) -> Result<File, ExecutionError> {
    use rustix::fs::{
        AtFlags, Mode, OFlags, RenameFlags, fstat, mkdirat, openat, renameat_with, statat, unlinkat,
    };
    let staging_name = format!(".colossus-write-{}.tmp", Uuid::now_v7());
    let staging_name = staging_name.as_str();
    mkdirat(parent, staging_name, Mode::RWXU).map_err(adapter_failure)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let staging = openat(parent, staging_name, flags, Mode::empty()).map_err(adapter_failure)?;
    let is_owned = |directory: &std::os::fd::OwnedFd, name: &OsStr, owned: &File| {
        statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .zip(fstat(owned).ok())
            .is_some_and(|(a, b)| a.st_dev == b.st_dev && a.st_ino == b.st_ino)
    };
    let result = (|| {
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file = File::from(
            openat(&staging, "data", flags, Mode::RUSR | Mode::WUSR).map_err(adapter_failure)?,
        );
        let published = (|| {
            file.write_all(bytes).map_err(adapter_failure)?;
            file.sync_all().map_err(adapter_failure)?;
            before_commit(&file)?;
            if !is_owned(&staging, OsStr::new("data"), &file) {
                return Err(adapter_failure("workspace staging identity changed"));
            }
            let flags = if create {
                RenameFlags::NOREPLACE
            } else {
                RenameFlags::empty()
            };
            renameat_with(&staging, "data", parent, leaf, flags).map_err(adapter_failure)
        })();
        if let Err(error) = published {
            if is_owned(&staging, OsStr::new("data"), &file) {
                let _ = unlinkat(&staging, "data", AtFlags::empty());
            }
            return Err(error);
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let committed = openat(parent, leaf, flags, Mode::empty())
            .map_err(|_| code_workspace::unconfirmed_write())?;
        confirm(&file, File::from(committed), bytes)?;
        Ok(file)
    })();
    let owned_directory = fstat(&staging)
        .ok()
        .zip(statat(parent, staging_name, AtFlags::SYMLINK_NOFOLLOW).ok())
        .is_some_and(|(a, b)| a.st_dev == b.st_dev && a.st_ino == b.st_ino);
    if owned_directory {
        // Never recurse into an entry that appeared in the staging directory.
        let _ = unlinkat(parent, staging_name, AtFlags::REMOVEDIR);
    }
    result
}

#[cfg(windows)]
pub(super) fn open_file(
    parent: &colossus_windows_native::BoundPath,
    leaf: &OsStr,
) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(parent.canonical_path().join(leaf))?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "workspace transfer rejects reparse points",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
pub(crate) fn publish(
    parent: &colossus_windows_native::BoundPath,
    leaf: &OsStr,
    bytes: &[u8],
    create: bool,
    before_commit: impl FnOnce(&File) -> Result<(), ExecutionError>,
) -> Result<File, ExecutionError> {
    use colossus_windows_native::BoundPath;
    use std::os::windows::fs::OpenOptionsExt as _;
    const GENERIC_READ_WRITE_DELETE: u32 = 0xc001_0000;
    const FILE_SHARE_READ: u32 = 1;
    let staging_name = format!(".colossus-write-{}.tmp", Uuid::now_v7());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_READ_WRITE_DELETE)
        .share_mode(FILE_SHARE_READ)
        .open(parent.canonical_path().join(staging_name))
        .map_err(adapter_failure)?;
    let published = (|| {
        file.write_all(bytes).map_err(adapter_failure)?;
        file.sync_all().map_err(adapter_failure)?;
        before_commit(&file)?;
        parent
            .publish_open_file(&file, leaf, !create)
            .map_err(adapter_failure)
    })();
    if let Err(error) = published {
        let _ = BoundPath::discard_open_file(&file);
        return Err(error);
    }
    let committed = open_file(parent, leaf).map_err(|_| code_workspace::unconfirmed_write())?;
    confirm(&file, committed, bytes)?;
    Ok(file)
}

#[cfg(test)]
#[test]
fn receipt_requires_the_staged_identity_and_complete_content() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("published");
    let other = directory.path().join("other");
    fs::write(&path, b"abc").unwrap();
    fs::write(&other, b"abc").unwrap();
    let staged = File::open(&path).unwrap();
    confirm(&staged, File::open(&path).unwrap(), b"abc").unwrap();
    for (target, expected) in [(&other, b"abc".as_slice()), (&path, b"abd"), (&path, b"ab")] {
        assert!(matches!(
            confirm(&staged, File::open(target).unwrap(), expected),
            Err(ExecutionError::OutcomeUnknown(_))
        ));
    }
}
