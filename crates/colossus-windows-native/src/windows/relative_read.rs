//! Read-only analogue of a component-wise openat walk. Never resolve a
//! descendant against the process working directory or a reconstructed prefix.

use super::*;
use std::{ffi::OsStr, path::Component};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::Foundation::{OBJ_CASE_INSENSITIVE, UNICODE_STRING},
};

impl BoundPathInner {
    pub(crate) fn open_relative_file(&self, relative: &Path) -> Result<File, WindowsNativeError> {
        if !matches!(self.kind, BoundKind::Directory) || self.appcontainer || self.immutable {
            return Err(WindowsNativeError::InvalidInput);
        }
        // Retain the first chain through the second walk so a replaced name
        // cannot reuse a released identity. Check the full root binding once.
        let mut retained = walk(&self.file, relative)?;
        let current = walk(&self.file, relative)?;
        for (original, reopened) in retained.iter().zip(&current) {
            if file_identity(original)? != file_identity(reopened)? {
                return Err(WindowsNativeError::IdentityChanged);
            }
        }
        self.revalidate()?;
        retained.pop().ok_or(WindowsNativeError::InvalidInput)
    }
}

fn walk(root: &File, relative: &Path) -> Result<Vec<File>, WindowsNativeError> {
    let mut chain = Vec::new();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(WindowsNativeError::InvalidInput);
        };
        let kind = if components.peek().is_some() {
            BoundKind::Directory
        } else {
            BoundKind::File
        };
        let parent = chain.last().unwrap_or(root);
        chain.push(open_component(parent, name, kind)?);
    }
    Ok(chain)
}

fn open_component(
    parent: &File,
    name: &OsStr,
    kind: BoundKind,
) -> Result<File, WindowsNativeError> {
    let mut encoded: Vec<u16> = name.encode_wide().collect();
    if encoded.is_empty()
        || encoded.len() > 255
        || encoded.iter().any(|unit| matches!(*unit, 0 | 47 | 92 | 58))
        || crate::is_dos_device_name(name)
    {
        return Err(WindowsNativeError::InvalidInput);
    }
    let mut name = UNICODE_STRING {
        Length: (encoded.len() * 2) as u16,
        MaximumLength: (encoded.len() * 2) as u16,
        Buffer: encoded.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle().cast(),
        ObjectName: &mut name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null(),
    };
    let (access, options) = match kind {
        BoundKind::Directory => (FILE_READ_ATTRIBUTES | READ_CONTROL, FILE_DIRECTORY_FILE),
        BoundKind::File => (FILE_GENERIC_READ, FILE_NON_DIRECTORY_FILE),
    };
    let mut output = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the retained parent, single-component name buffer and both
    // outputs live through this synchronous open of an existing object.
    let result = unsafe {
        NtCreateFile(
            &mut output,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if result < 0 {
        // SAFETY: translation takes only the returned NTSTATUS value.
        let error = unsafe { RtlNtStatusToDosError(result) };
        return Err(WindowsNativeError::Io {
            operation: "open existing relative component",
            source: std::io::Error::from_raw_os_error(error as i32),
        });
    }
    if output.is_null() || output == INVALID_HANDLE_VALUE {
        return Err(WindowsNativeError::IdentityChanged);
    }
    // SAFETY: successful NtCreateFile transferred ownership of this handle.
    let file = unsafe { File::from_raw_handle(output.cast()) };
    check_component_kind(&file, kind)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use crate::{BoundPath, WindowsNativeError};
    use std::{
        fs,
        io::{Read as _, Write as _},
        path::Path,
        process::Command,
    };

    #[test]
    fn relative_read_keeps_the_exact_file_and_rejects_changed_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("assets");
        let name = Path::new("some files/nested/λ.txt");
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"first").unwrap();
        let directory = BoundPath::open_directory(&root).unwrap();
        let mut read = directory.open_relative_file(name).unwrap();
        assert!(read.write_all(b"unwanted").is_err());
        fs::rename(&path, root.join("retained")).unwrap();
        fs::write(&path, b"next").unwrap();
        let mut contents = String::new();
        read.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "first");
        let mut replacement = directory.open_relative_file(name).unwrap();
        contents.clear();
        replacement.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "next");
        drop((read, replacement));
        fs::rename(&root, temp.path().join("moved")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(matches!(
            directory.open_relative_file(name),
            Err(WindowsNativeError::IdentityChanged)
        ));
    }

    #[test]
    fn relative_read_only_accepts_regular_descendants() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let sibling = temp.path().join("sibling");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("file"), b"fixture").unwrap();
        fs::write(root.join("file"), b"fixture").unwrap();
        let directory = BoundPath::open_directory(&root).unwrap();
        for name in [
            "",
            ".",
            "../sibling/file",
            "file:stream",
            "file/sub",
            "missing",
            "NUL",
        ] {
            assert!(
                directory.open_relative_file(Path::new(name)).is_err(),
                "{name}"
            );
        }
        assert!(directory.open_relative_file(&root.join("file")).is_err());
        assert!(!root.join("missing").exists());
        assert!(
            Command::new("cmd.exe")
                .current_dir(temp.path())
                .args(["/d", "/c", "mklink", "/J", "root\\link", "sibling"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(matches!(
            directory.open_relative_file(Path::new("link/file")),
            Err(WindowsNativeError::ReparsePoint)
        ));
    }
}
