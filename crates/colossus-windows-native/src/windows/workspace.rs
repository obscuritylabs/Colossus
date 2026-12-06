//! Admit one job package to a pinned private scratch tree and retire it after the Job drains.
use super::*;
use crate::BoundPath;
use windows_sys::{
    Wdk::Storage::FileSystem::NtSetSecurityObject,
    Win32::{
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            },
            GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION, SetSecurityDescriptorSacl,
        },
        Storage::FileSystem::{FILE_READ_DATA, WRITE_DAC, WRITE_OWNER},
    },
};

/// Temporarily grants an OS-created job package access to a private working directory.
/// Keep the directory pin until every process in the job has exited and `close` succeeds.
pub struct WorkspacePackageAccess {
    root: BoundPath,
    package: LocalSecurityDescriptor,
    limit: usize,
    active: bool,
}

impl WorkspacePackageAccess {
    /// The caller authenticates this exact stable directory against its signed job
    /// and supplies the SID from its newly created AppContainer profile.
    pub fn open(root: BoundPath, package: &str, limit: usize) -> Result<Self, WindowsNativeError> {
        // A normal well-known SID must never be admitted as a job package.
        if !package.starts_with("S-1-15-2-") || package.split('-').count() != 11 || limit == 0 {
            return Err(WindowsNativeError::InvalidInput);
        }
        let pin = BoundPath::open_stable_directory(root.canonical_path())?;
        if pin.identity() != root.identity() {
            return Err(WindowsNativeError::IdentityChanged);
        }
        let root = pin;
        root.validate_private_owner_dacl()?;
        root.revalidate()?;
        let encoded: Vec<u16> = package.encode_utf16().chain([0]).collect();
        let mut sid = null_mut();
        // SAFETY: terminated profile SID and writable pointer; LocalFree owns the result.
        if unsafe { ConvertStringSidToSidW(encoded.as_ptr(), &mut sid) } == 0 {
            return Err(last_error("decode workspace job package"));
        }
        let access = Self {
            root,
            package: LocalSecurityDescriptor(sid),
            limit,
            active: true,
        };
        access.walk(true)?;
        Ok(access)
    }

    /// Retire package access, including files created during execution. A failed
    /// retirement is an error even when the command succeeded.
    pub fn close(&mut self) -> Result<(), WindowsNativeError> {
        if self.active {
            self.walk(false)?;
            self.root.validate_private_owner_dacl()?;
            self.active = false;
        }
        Ok(())
    }

    fn walk(&self, admit: bool) -> Result<(), WindowsNativeError> {
        self.root.revalidate()?;
        let label = integrity_descriptor(admit)?;
        let mut remaining = self.limit;
        self.visit(self.root.canonical_path(), 0, admit, &label, &mut remaining)?;
        self.root.revalidate()
    }

    fn visit(
        &self,
        path: &Path,
        depth: usize,
        admit: bool,
        label: &LocalSecurityDescriptor,
        remaining: &mut usize,
    ) -> Result<(), WindowsNativeError> {
        if depth > 256 || *remaining == 0 {
            return Err(WindowsNativeError::InvalidInput);
        }
        *remaining -= 1;
        let metadata = fs::symlink_metadata(path).map_err(|source| WindowsNativeError::Io {
            operation: "inspect workspace entry",
            source,
        })?;
        let directory = metadata.is_dir();
        let kind = if directory {
            BoundKind::Directory
        } else {
            BoundKind::File
        };
        // The parent is pinned throughout read_dir and this visit. OPEN_REPARSE_POINT
        // rejects all redirectors. Request data access and deny delete sharing so
        // link count and pathname cannot change while the security handle is in use.
        let file = open_exact(
            path,
            kind,
            FILE_READ_DATA | WRITE_DAC | WRITE_OWNER,
            true,
            true,
        )?;
        if !directory && file_link_count(&file)? != 1 {
            return Err(WindowsNativeError::UnsafePermissions);
        }
        if admit {
            validate_private_owner_dacl(&file)?;
        }
        // Update each object through its exact handle. High-level tree setters would
        // propagate inheritable ACEs into descendants before checking their links.
        let package = admit.then_some(self.package.0);
        set_object_access(&file, directory, package, label)?;
        if !admit {
            validate_private_owner_dacl(&file)?;
        }
        if directory {
            let entries = fs::read_dir(path).map_err(|source| WindowsNativeError::Io {
                operation: "read workspace directory",
                source,
            })?;
            let mut failure = None;
            for entry in entries {
                let result = entry
                    .map_err(|source| WindowsNativeError::Io {
                        operation: "read workspace entry",
                        source,
                    })
                    .and_then(|entry| {
                        self.visit(&entry.path(), depth + 1, admit, label, remaining)
                    });
                if let Err(error) = result {
                    if admit {
                        return Err(error);
                    }
                    failure.get_or_insert(error);
                }
                if *remaining == 0 && failure.is_some() {
                    break;
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(())
    }
}

impl Drop for WorkspacePackageAccess {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn integrity_descriptor(admit: bool) -> Result<LocalSecurityDescriptor, WindowsNativeError> {
    let label = if admit {
        "S:(ML;OICI;NW;;;LW)"
    } else {
        "S:(ML;OICI;NW;;;ME)"
    };
    let sddl: Vec<u16> = label.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: fixed terminated SDDL and valid output; owner frees the allocation.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SECURITY_DESCRIPTOR_REVISION,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(last_error("construct workspace integrity descriptor"));
    }
    Ok(LocalSecurityDescriptor(descriptor))
}

fn set_object_access(
    file: &File,
    directory: bool,
    package: Option<PSID>,
    label: &LocalSecurityDescriptor,
) -> Result<(), WindowsNativeError> {
    let inheritance = if directory {
        SUB_CONTAINERS_AND_OBJECTS_INHERIT
    } else {
        NO_INHERITANCE
    };
    with_security_attributes(PRIVATE_FILE_LABELS, inheritance, package, |attributes| {
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = null_mut();
        // SAFETY: both descriptors and the SACL they borrow remain valid until
        // the synchronous update on the exact open filesystem object returns.
        if unsafe { GetSecurityDescriptorSacl(label.0, &mut present, &mut acl, &mut defaulted) }
            == 0
            || present == 0
            || acl.is_null()
            || unsafe { SetSecurityDescriptorSacl(attributes.lpSecurityDescriptor, 1, acl, 0) } == 0
        {
            return Err(last_error("attach workspace integrity label"));
        }
        // SAFETY: retained handle has WRITE_DAC and WRITE_OWNER. The native
        // per-object operation does not traverse descendants or follow paths.
        let status = unsafe {
            NtSetSecurityObject(
                file.as_raw_handle().cast(),
                DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION,
                attributes.lpSecurityDescriptor,
            )
        };
        if status < 0 {
            return Err(WindowsNativeError::Io {
                operation: "set workspace package access",
                source: std::io::Error::from_raw_os_error(
                    unsafe { RtlNtStatusToDosError(status) } as i32
                ),
            });
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests;
