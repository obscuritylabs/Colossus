//! Integrity check for optional workspace runtime packages. The complete
//! package digest is part of the executable path covered by the permit.
use super::*;
use std::io;

const PREFIX: &str = "colossus-runtime-v1-";
const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

fn package(path: &Path) -> Option<(&Path, &str)> {
    // Windows has <package>/node.exe, Unix has <package>/bin/node.
    path.ancestors().skip(1).take(2).find_map(|root| {
        let digest = root.file_name()?.to_str()?.strip_prefix(PREFIX)?;
        Some((root, digest))
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "managed workspace runtime changed or is incomplete",
    )
}

/// Preserve the managed package identity while resolving an explicit grant.
/// A link replacing the interpreter must never turn a pin into a plain path.
pub fn validate_workspace_runtime_path(configured: &Path, canonical: &Path) -> io::Result<()> {
    if let Some((root, expected)) = package(configured) {
        let (resolved, actual) = package(canonical).ok_or_else(invalid)?;
        if expected.len() != 64
            || !expected.bytes().all(|b| b.is_ascii_hexdigit())
            || expected != actual
            || configured.strip_prefix(root).ok() != canonical.strip_prefix(resolved).ok()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) async fn verify(executable: &Path) -> Result<(), ExecutionError> {
    let Some((root, expected)) = package(executable) else {
        return Ok(());
    };
    validate_workspace_runtime_path(executable, executable)
        .map_err(|_| ExecutionError::AuthorityRevoked)?;
    let root = root.to_owned();
    let executable = executable.to_owned();
    let expected = expected.to_owned();
    tokio::task::spawn_blocking(move || {
        if fs::canonicalize(&executable)? != executable
            || fingerprint(&root, &executable)? != expected
        {
            return Err(invalid());
        }
        Ok(())
    })
    .await
    .map_err(|_| ExecutionError::AuthorityRevoked)?
    .map_err(|_| ExecutionError::AuthorityRevoked)
}

#[cfg(windows)]
fn reject_reparse(metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(windows)]
fn package_reader(path: &Path, limit: u64) -> io::Result<impl Read> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // Check the handle we hash, even if the listing reported a regular file.
    let metadata = file.metadata()?;
    reject_reparse(&metadata)?;
    if !metadata.is_file() || !metadata.permissions().readonly() {
        return Err(invalid());
    }
    // Buffer large executables without reading past the package byte budget.
    let capacity = metadata.len().clamp(8192, 128 * 1024) as usize;
    Ok(io::BufReader::with_capacity(capacity, file.take(limit)))
}

#[cfg(not(windows))]
fn package_reader(path: &Path, limit: u64) -> io::Result<impl Read> {
    Ok(fs::File::open(path)?.take(limit))
}

// Match scripts/install-workspace-runtime.py. Include library bytes and reject
// additional files, links, devices and overlarge packages before process launch.
fn fingerprint(root: &Path, executable: &Path) -> io::Result<String> {
    let mut directories = vec![root.to_path_buf()];
    let mut files = BTreeMap::new();
    let mut remaining = MAX_ENTRIES;
    let mut found_program = false;
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
            let entry = entry?;
            let path = entry.path();
            // On Windows the directory listing already contains file attributes.
            // Recheck directories by path and files on the opened handle below.
            let metadata = if cfg!(windows) && entry.file_type()?.is_file() {
                entry.metadata()?
            } else {
                fs::symlink_metadata(&path)?
            };
            #[cfg(windows)]
            reject_reparse(&metadata)?;
            if metadata.is_dir() {
                directories.push(path);
            } else if metadata.is_file() {
                let program = path == executable;
                found_program |= program;
                if !metadata.permissions().readonly() {
                    return Err(invalid());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mode = metadata.permissions().mode() & 0o7777;
                    if mode != if program { 0o555 } else { 0o444 } {
                        return Err(invalid());
                    }
                }
                let name = path
                    .strip_prefix(root)
                    .map_err(|_| invalid())?
                    .to_str()
                    .ok_or_else(invalid)?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                files.insert(name, path);
            } else {
                return Err(invalid());
            }
        }
    }
    if !found_program {
        return Err(invalid());
    }
    let mut package = Sha256::new();
    let mut budget = MAX_BYTES;
    for (name, path) in files {
        let mut file = package_reader(&path, budget + 1)?;
        let mut digest = Sha256::new();
        let bytes = io::copy(&mut file, &mut digest)?;
        budget = budget.checked_sub(bytes).ok_or_else(invalid)?;
        package.update(name.as_bytes());
        package.update([0]);
        package.update(digest.finalize());
    }
    Ok(hex::encode(package.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writable(path: &Path) {
        #[cfg(windows)]
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "this Windows-only test clears the read-only attribute on its own fixture"
        )]
        {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(false);
            fs::set_permissions(path, permissions).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn write_sealed(path: &Path, data: &[u8]) {
        if path.exists() {
            writable(path);
        }
        fs::write(path, data).unwrap();
        #[cfg(windows)]
        {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = if path.ends_with("node") { 0o555 } else { 0o444 };
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn package_reads_check_the_open_handle_and_bound_buffered_reads() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let bytes = vec![42; 128 * 1024 + 17];
        write_sealed(&library, &bytes);
        let limit = bytes.len() - 1;
        let mut contents = Vec::new();
        package_reader(&library, limit as u64)
            .unwrap()
            .read_to_end(&mut contents)
            .unwrap();
        assert_eq!(contents, &bytes[..limit]);

        let listing = fs::read_dir(temp.path()).unwrap().next().unwrap().unwrap();
        assert!(listing.metadata().unwrap().permissions().readonly());
        writable(&library);
        assert!(package_reader(&library, MAX_BYTES).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn managed_runtime_rejects_a_junction_even_to_an_empty_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("package");
        let program = root.join("node");
        fs::create_dir(&root).unwrap();
        fs::create_dir(temp.path().join("sibling")).unwrap();
        write_sealed(&program, b"node");
        assert!(fingerprint(&root, &program).is_ok());
        assert!(
            Command::new("cmd.exe")
                .current_dir(temp.path())
                .args(["/d", "/c", "mklink", "/J", "package\\link", "sibling"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(fingerprint(&root, &program).is_err());
        writable(&program);
    }

    #[tokio::test]
    async fn managed_runtime_revalidates_library_content_and_executable_identity() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let stage = base.join("stage");
        fs::create_dir_all(stage.join("bin")).unwrap();
        let staged = stage.join("bin").join("node");
        write_sealed(&staged, b"interpreter");
        write_sealed(&stage.join("library"), b"original");
        let digest = fingerprint(&stage, &staged).unwrap();
        assert_eq!(
            digest,
            "45354aa5e67e7de0b603a05d0b02e5ab8cdae047d2c45431a625be0256f54051"
        );
        let root = base.join(format!("{PREFIX}{digest}"));
        fs::rename(stage, &root).unwrap();
        let program = root.join("bin").join("node");
        validate_workspace_runtime_path(&program, &program).unwrap();
        assert!(validate_workspace_runtime_path(&program, &base.join("node")).is_err());
        verify(&program).await.unwrap();
        writable(&root.join("library"));
        assert!(verify(&program).await.is_err());
        write_sealed(&root.join("library"), b"modified");
        assert!(verify(&program).await.is_err());
        write_sealed(&root.join("library"), b"original");
        write_sealed(&program, b"new executable");
        assert!(verify(&program).await.is_err());
        writable(&program);
        writable(&root.join("library"));
        verify(&base.join("system/python")).await.unwrap();
    }
}
