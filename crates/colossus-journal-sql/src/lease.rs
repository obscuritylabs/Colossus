use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use colossus_home::{ConfinedFile, ConfinedRoot, HomeError};
use colossus_ports::StoreError;
use fs4::fs_std::FileExt as _;

pub(crate) struct JournalFiles {
    pub(crate) database: ConfinedFile,
    pub(crate) writer: ConfinedFile,
    nested_directory: Option<ConfinedRoot>,
    root: ConfinedRoot,
}

#[cfg(unix)]
type SidecarIdentity = (u64, u64);
#[cfg(not(unix))]
type SidecarIdentity = ConfinedFile;

/// The open WAL connection owns these names until it closes. A file absent
/// when the connection opens may first appear during its own write.
pub(crate) struct LiveSidecars([Option<SidecarIdentity>; 2]);

impl LiveSidecars {
    pub(crate) fn capture(files: &JournalFiles) -> Result<Self, StoreError> {
        Ok(Self([
            files.observe_sidecar("-wal")?,
            files.observe_sidecar("-shm")?,
        ]))
    }

    pub(crate) fn check(
        &mut self,
        files: &JournalFiles,
        after_write: bool,
    ) -> Result<(), StoreError> {
        files.revalidate()?;
        // The connection only writes in WAL mode. An unexpected rollback
        // journal is never part of a transaction on this live connection.
        match std::fs::symlink_metadata(sidecar(files.database.path(), "-journal")) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => return Err(path_error("unexpected rollback journal")),
        }
        for (expected, suffix) in self.0.iter_mut().zip(["-wal", "-shm"]) {
            let actual = files.observe_sidecar(suffix)?;
            match (&*expected, actual) {
                (None, None) => {}
                (None, Some(actual)) if after_write => *expected = Some(actual),
                (Some(expected), Some(actual)) if same_sidecar(expected, &actual)? => {}
                _ => return Err(path_error("SQLite side file changed")),
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn same_sidecar(a: &SidecarIdentity, b: &SidecarIdentity) -> Result<bool, StoreError> {
    Ok(a == b)
}

#[cfg(not(unix))]
fn same_sidecar(a: &SidecarIdentity, b: &SidecarIdentity) -> Result<bool, StoreError> {
    a.shares_identity(b.file()).map_err(path_error)
}

impl JournalFiles {
    pub(crate) fn acquire(
        root: &ConfinedRoot,
        relative: &Path,
        before_create: impl FnOnce() -> Result<(), StoreError>,
    ) -> Result<Self, StoreError> {
        root.relative(&root.path().join(relative))
            .map_err(path_error)?;
        let nested_directory = match relative
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => {
                let path = root.prepare_directory(parent).map_err(path_error)?;
                Some(ConfinedRoot::bind(path).map_err(path_error)?)
            }
            None => None,
        };
        let writer = root
            .open_file(&sidecar(relative, ".writer.lock"))
            .map_err(path_error)?;
        if !writer.file().try_lock_exclusive().map_err(path_error)? {
            return Err(StoreError::WriterLeaseHeld);
        }
        // SQLite creates and retires these siblings itself. Reject redirects, shared
        // hard links and foreign files before allowing its VFS to open any of them.
        let mut has_sidecar = false;
        for suffix in ["-wal", "-shm", "-journal"] {
            let side_path = root
                .prepare_file(&sidecar(relative, suffix))
                .map_err(path_error)?;
            has_sidecar |= side_path.try_exists().map_err(path_error)?;
        }
        let database = match root.open_existing_file_read_write(relative) {
            Ok(file) => {
                if file.file().metadata().map_err(path_error)?.len() == 0 {
                    before_create()?;
                }
                file
            }
            Err(HomeError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
                if has_sidecar {
                    return Err(StoreError::Verification(
                        "SQLite side files exist without the journal database".into(),
                    ));
                }
                before_create()?;
                root.open_file(relative).map_err(path_error)?
            }
            Err(error) => return Err(path_error(error)),
        };
        let files = Self {
            database,
            writer,
            nested_directory,
            root: root.clone(),
        };
        files.revalidate()?;
        Ok(files)
    }

    pub(crate) fn revalidate(&self) -> Result<(), StoreError> {
        if let Some(directory) = &self.nested_directory {
            directory.revalidate().map_err(path_error)?;
        }
        self.writer.revalidate(&self.root).map_err(path_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // Closing another descriptor for the database while SQLite is active
            // would release process-scoped POSIX locks on its inode.
            let expected = self.database.file().metadata().map_err(path_error)?;
            let current = std::fs::symlink_metadata(self.database.path()).map_err(path_error)?;
            if !current.is_file()
                || current.nlink() != 1
                || current.dev() != expected.dev()
                || current.ino() != expected.ino()
            {
                return Err(path_error("changed database"));
            }
        }
        #[cfg(not(unix))]
        self.database.revalidate(&self.root).map_err(path_error)?;
        Ok(())
    }

    #[cfg(unix)]
    fn observe_sidecar(&self, suffix: &str) -> Result<Option<SidecarIdentity>, StoreError> {
        use std::os::unix::fs::MetadataExt;
        // A fresh open+close of SQLite's shared-memory inode would silently
        // release the connection's process-scoped POSIX locks. Stat the name.
        match std::fs::symlink_metadata(sidecar(self.database.path(), suffix)) {
            Ok(file)
                if file.is_file()
                    && file.nlink() == 1
                    && file.uid() == self.database.file().metadata().map_err(path_error)?.uid() =>
            {
                Ok(Some((file.dev(), file.ino())))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            _ => Err(path_error("unsafe SQLite side file")),
        }
    }

    #[cfg(not(unix))]
    fn observe_sidecar(&self, suffix: &str) -> Result<Option<SidecarIdentity>, StoreError> {
        let path = sidecar(self.database.path(), suffix);
        let relative = self.root.relative(&path).map_err(path_error)?;
        match self.root.open_existing_file(relative) {
            Ok(file) => Ok(Some(file)),
            Err(HomeError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(path_error(error)),
        }
    }
}

fn sidecar(relative: &Path, suffix: &str) -> PathBuf {
    let mut name = relative.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) fn path_error(_: impl std::fmt::Debug) -> StoreError {
    StoreError::Adapter(
        "SQLite journal requires an owner-private directory and safely bound regular files".into(),
    )
}
