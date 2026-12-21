use crate::{FileIdentity, WindowsNativeError};
use std::{
    fs::{self, File, OpenOptions},
    mem::{offset_of, size_of, zeroed},
    os::windows::{
        ffi::{OsStrExt as _, OsStringExt as _},
        fs::OpenOptionsExt as _,
        io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle, RawHandle},
        process::CommandExt as _,
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DISPOSITION_INFORMATION_EX, FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS,
    FILE_RENAME_REPLACE_IF_EXISTS, FileDispositionInformationEx, FileRenameInformationEx,
    NtSetInformationFile,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE, LocalFree, NO_ERROR, RtlNtStatusToDosError},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_FLAGS, ACE_HEADER,
        Authorization::{
            EXPLICIT_ACCESS_W, GetSecurityInfo, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS,
            SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
        InitializeSecurityDescriptor, IsValidSid, NO_INHERITANCE, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
        TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid,
        WinLocalSystemSid,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, READ_CONTROL, SYNCHRONIZE,
    },
    System::{
        Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        IO::IO_STATUS_BLOCK,
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        SystemServices::{
            ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, OpenProcessToken, OpenThread,
            QueryFullProcessImageNameW, ResumeThread, THREAD_SUSPEND_RESUME,
        },
    },
};

mod appcontainer;
pub use appcontainer::AppContainerPrincipal;
mod package;
pub use package::{ExclusiveAppContainerProfile, system_windows_directory};
mod profile;
pub use profile::{current_user_local_app_data_directory, current_user_profile_directory};
mod directory_creation;
pub use directory_creation::PrivateDirectoryCreation;
pub(super) mod enrolled;
mod file_retirement;
mod job_accounting;
mod mandatory;
mod relative_read;
mod workspace;
pub use workspace::WorkspacePackageAccess;
mod window_station;
pub use window_station::OwnedAppContainerWindowStation;

pub(super) fn configure_suspended_process(command: &mut std::process::Command) {
    command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
}

pub(super) fn create_private_directory(path: &Path) -> Result<(), WindowsNativeError> {
    let encoded = nul_terminated_path(path)?;
    let parent_path = path.parent().ok_or(WindowsNativeError::InvalidInput)?;
    let parent = open_bound(parent_path, BoundKind::Directory)?;

    with_private_security_attributes(
        PRIVATE_DIRECTORY_LABELS,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        |attributes| {
            // SAFETY: the path and security descriptor are NUL-terminated/live for the call.
            if unsafe { CreateDirectoryW(encoded.as_ptr(), attributes) } == 0 {
                return Err(last_error("create private directory"));
            }
            Ok(())
        },
    )?;

    let created = match open_bound(path, BoundKind::Directory) {
        Ok(created) => created,
        Err(error) => {
            let _ = fs::remove_dir(path);
            return Err(error);
        }
    };
    if let Err(error) = created
        .validate_private_owner_dacl()
        .and_then(|()| created.revalidate())
        .and_then(|()| parent.revalidate())
    {
        let _ = fs::remove_dir(path);
        return Err(error);
    }
    Ok(())
}

pub(super) fn create_private_file(path: &Path, contents: &[u8]) -> Result<(), WindowsNativeError> {
    let encoded = nul_terminated_path(path)?;
    let parent_path = path.parent().ok_or(WindowsNativeError::InvalidInput)?;
    let parent = open_bound(parent_path, BoundKind::Directory)?;

    let handle =
        with_private_security_attributes(PRIVATE_FILE_LABELS, NO_INHERITANCE, |attributes| {
            // SAFETY: the path and security descriptor are NUL-terminated/live for the call.
            // CREATE_NEW plus FILE_FLAG_OPEN_REPARSE_POINT never follows an existing name.
            let handle = unsafe {
                CreateFileW(
                    encoded.as_ptr(),
                    FILE_GENERIC_WRITE,
                    0,
                    attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                return Err(last_error("create private file"));
            }
            // SAFETY: CreateFileW returned one newly owned valid handle.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle.cast()) })
        })?;

    let mut file = File::from(handle);
    if let Err(source) =
        std::io::Write::write_all(&mut file, contents).and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(WindowsNativeError::Io {
            operation: "write private file",
            source,
        });
    }
    drop(file);

    let created = match open_bound(path, BoundKind::File) {
        Ok(created) => created,
        Err(error) => {
            let _ = fs::remove_file(path);
            return Err(error);
        }
    };
    if let Err(error) = created
        .validate_private_owner_dacl()
        .and_then(|()| created.revalidate())
        .and_then(|()| parent.revalidate())
    {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// Stable operation labels reported when private security construction fails.
#[derive(Clone, Copy)]
struct PrivateSecurityLabels {
    dacl: &'static str,
    descriptor: &'static str,
}

const PRIVATE_DIRECTORY_LABELS: PrivateSecurityLabels = PrivateSecurityLabels {
    dacl: "build private directory DACL",
    descriptor: "build private directory security descriptor",
};

const PRIVATE_FILE_LABELS: PrivateSecurityLabels = PrivateSecurityLabels {
    dacl: "build private file DACL",
    descriptor: "build private file security descriptor",
};

/// Build one protected owner-only security descriptor and lend it to `action`.
///
/// The DACL grants the current user, `LocalSystem`, and `BUILTIN\Administrators`
/// only, and `SE_DACL_PROTECTED` blocks every inherited parent entry.
fn with_private_security_attributes<T>(
    labels: PrivateSecurityLabels,
    inheritance: ACE_FLAGS,
    action: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T, WindowsNativeError>,
) -> Result<T, WindowsNativeError> {
    with_security_attributes(labels, inheritance, None, action)
}

fn with_security_attributes<T>(
    labels: PrivateSecurityLabels,
    inheritance: ACE_FLAGS,
    package: Option<PSID>,
    action: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T, WindowsNativeError>,
) -> Result<T, WindowsNativeError> {
    let current_user_storage = current_user_sid()?;
    let local_system_storage = well_known_sid(WinLocalSystemSid)?;
    let administrators_storage = well_known_sid(WinBuiltinAdministratorsSid)?;
    let current_user = current_user_storage.as_ptr().cast_mut().cast();
    let local_system = local_system_storage.as_ptr().cast_mut().cast();
    let administrators = administrators_storage.as_ptr().cast_mut().cast();
    let mut entries = vec![
        private_access_entry(current_user, inheritance),
        private_access_entry(local_system, inheritance),
        private_access_entry(administrators, inheritance),
    ];
    if let Some(package) = package {
        let mut entry = private_access_entry(package, inheritance);
        // The enrolled browser may manage its cache, but cannot grant another
        // principal access or change ownership of the trusted profile root.
        entry.grfAccessPermissions = appcontainer::PACKAGE_PROFILE_RIGHTS;
        entries.push(entry);
    }
    let mut acl = null_mut();
    // SAFETY: all three trustee SIDs remain valid until the allocated ACL is built.
    let result = unsafe {
        SetEntriesInAclW(
            u32::try_from(entries.len()).expect("private ACL entry count fits u32"),
            entries.as_mut_ptr(),
            null(),
            &raw mut acl,
        )
    };
    if result != NO_ERROR || acl.is_null() {
        return Err(WindowsNativeError::Io {
            operation: labels.dacl,
            source: std::io::Error::from_raw_os_error(i32::try_from(result).unwrap_or(i32::MAX)),
        });
    }
    let _acl = LocalAcl(acl);

    let mut descriptor = SECURITY_DESCRIPTOR::default();
    // SAFETY: descriptor is writable and all borrowed ACL/SID storage outlives the call.
    if !unsafe {
        InitializeSecurityDescriptor((&raw mut descriptor).cast(), SECURITY_DESCRIPTOR_REVISION)
            != 0
            && SetSecurityDescriptorOwner((&raw mut descriptor).cast(), current_user, 0) != 0
            && SetSecurityDescriptorDacl((&raw mut descriptor).cast(), 1, acl, 0) != 0
            && SetSecurityDescriptorControl(
                (&raw mut descriptor).cast(),
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ) != 0
    } {
        return Err(last_error(labels.descriptor));
    }
    // A general creation SACL requires the unrelated auditing privilege. The
    // native owner sets LABEL information on the retained profile allocation
    // before package admission; AppContainer-created descendants inherit Low.
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>())
            .expect("security attributes size fits u32"),
        lpSecurityDescriptor: (&raw mut descriptor).cast(),
        bInheritHandle: 0,
    };
    action(&attributes)
}

pub(super) fn replace_private_file(
    source_path: &Path,
    destination_path: &Path,
) -> Result<(), WindowsNativeError> {
    if source_path == destination_path
        || source_path.parent().is_none()
        || source_path.parent() != destination_path.parent()
    {
        return Err(WindowsNativeError::InvalidInput);
    }
    let parent_path = source_path
        .parent()
        .ok_or(WindowsNativeError::InvalidInput)?;
    let parent = open_bound(parent_path, BoundKind::Directory)?;
    parent.validate_ancestor_namespace_authority()?;
    parent.validate_private_owner_dacl()?;
    parent.revalidate()?;
    let source = open_bound_with_access(
        source_path,
        BoundKind::File,
        GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
        false,
    )?;
    source.validate_ancestor_namespace_authority()?;
    source.validate_private_owner_dacl()?;
    source.revalidate()?;
    if destination_path.exists() {
        let destination = open_bound(destination_path, BoundKind::File)?;
        destination.validate_ancestor_namespace_authority()?;
        destination.validate_private_owner_dacl()?;
        destination.revalidate()?;
    }

    let destination_leaf = destination_path
        .file_name()
        .ok_or(WindowsNativeError::InvalidInput)?;
    source
        .file
        .sync_all()
        .map_err(|source| WindowsNativeError::Io {
            operation: "flush private replacement file",
            source,
        })?;
    source.revalidate()?;
    parent.revalidate()?;
    rename_open_file(&source.file, &parent.file, destination_leaf, true)?;
    let committed = open_bound(destination_path, BoundKind::File)?;
    if committed.identity != source.identity {
        return Err(WindowsNativeError::IdentityChanged);
    }
    committed
        .validate_ancestor_namespace_authority()
        .and_then(|()| committed.validate_private_owner_dacl())
        .and_then(|()| committed.revalidate())
        .and_then(|()| parent.revalidate())
}

pub(super) fn discard_staged_file(file: &File) -> Result<(), WindowsNativeError> {
    file_retirement::mark_for_unlink(file)
}

pub(super) fn rename_open_file(
    source: &File,
    parent: &File,
    destination_leaf: &std::ffi::OsStr,
    replace: bool,
) -> Result<(), WindowsNativeError> {
    if Path::new(destination_leaf).file_name() != Some(destination_leaf)
        || destination_leaf.to_string_lossy().contains(':')
        || crate::is_dos_device_name(destination_leaf)
    {
        return Err(WindowsNativeError::InvalidInput);
    }
    let mut encoded = destination_leaf.encode_wide().collect::<Vec<_>>();
    if encoded.is_empty() || encoded.contains(&0) {
        return Err(WindowsNativeError::InvalidInput);
    }
    let name_bytes = encoded
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|size| u32::try_from(size).ok())
        .ok_or(WindowsNativeError::InvalidInput)?;
    encoded.push(0);
    let buffer_bytes = offset_of!(FILE_RENAME_INFORMATION, FileName)
        .checked_add(encoded.len() * size_of::<u16>())
        .and_then(|size| u32::try_from(size).ok())
        .ok_or(WindowsNativeError::InvalidInput)?;
    // Struct storage preserves alignment while reserving the variable-length name tail.
    let mut buffer = vec![
        FILE_RENAME_INFORMATION::default();
        (buffer_bytes as usize).div_ceil(size_of::<FILE_RENAME_INFORMATION>())
    ];
    buffer[0].Anonymous.Flags = FILE_RENAME_POSIX_SEMANTICS
        | if replace {
            FILE_RENAME_REPLACE_IF_EXISTS
        } else {
            0
        };
    buffer[0].RootDirectory = parent.as_raw_handle().cast();
    buffer[0].FileNameLength = name_bytes;
    // SAFETY: the aligned allocation covers the header and entire UTF-16 name tail;
    // its destination range does not overlap the separate encoded-name allocation.
    unsafe {
        std::ptr::copy_nonoverlapping(
            encoded.as_ptr(),
            buffer
                .as_mut_ptr()
                .cast::<u8>()
                .add(offset_of!(FILE_RENAME_INFORMATION, FileName))
                .cast::<u16>(),
            encoded.len(),
        );
    }
    let mut io_status = IO_STATUS_BLOCK::default();
    // Use the native operation for a leaf relative to the retained directory handle;
    // the Win32 wrapper performs DOS path conversion before calling this operation.
    // SAFETY: both handles remain live, the output status is writable, and the aligned
    // buffer contains exactly the initialized rename header and name bytes. POSIX
    // replacement keeps existing readers attached to the displaced file object.
    let status = unsafe {
        NtSetInformationFile(
            source.as_raw_handle().cast(),
            &mut io_status,
            buffer.as_ptr().cast(),
            buffer_bytes,
            FileRenameInformationEx,
        )
    };
    if status < 0 {
        // SAFETY: translating an NTSTATUS does not dereference caller-owned memory.
        let error = unsafe { RtlNtStatusToDosError(status) };
        return Err(WindowsNativeError::Io {
            operation: "publish open file",
            source: std::io::Error::from_raw_os_error(error as i32),
        });
    }

    Ok(())
}

fn nul_terminated_path(path: &Path) -> Result<Vec<u16>, WindowsNativeError> {
    if !path.is_absolute()
        || path.parent().is_none()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(WindowsNativeError::InvalidInput);
    }
    let mut encoded = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if encoded.contains(&0) {
        return Err(WindowsNativeError::InvalidInput);
    }
    encoded.push(0);
    Ok(encoded)
}

fn private_access_entry(sid: PSID, inheritance: ACE_FLAGS) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: SET_ACCESS,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    }
}

#[derive(Clone, Copy)]
pub(super) enum BoundKind {
    Directory,
    File,
}

pub(super) struct BoundPathInner {
    pub(super) file: File,
    pub(super) canonical_path: PathBuf,
    pub(super) identity: FileIdentity,
    ancestors: Vec<File>,
    kind: BoundKind,
    immutable: bool,
    pub(super) appcontainer: bool,
    appcontainer_scope: Option<std::sync::Arc<enrolled::Root>>,
}

pub(super) struct KillOnCloseJob {
    handle: OwnedHandle,
}

impl KillOnCloseJob {
    pub(super) fn assign_and_verify(
        process: RawHandle,
        process_id: u32,
        expected_image: FileIdentity,
    ) -> Result<Self, WindowsNativeError> {
        if process_id == 0 {
            return Err(WindowsNativeError::InvalidInput);
        }
        // SAFETY: null security attributes and name create one private unnamed job.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(last_error("create kill-on-close job"));
        }
        // SAFETY: CreateJobObjectW returned one newly owned non-null handle.
        let job = Self {
            handle: unsafe { OwnedHandle::from_raw_handle(handle.cast()) },
        };
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the buffer matches JobObjectExtendedLimitInformation exactly.
        if unsafe {
            SetInformationJobObject(
                job.handle.as_raw_handle().cast(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                    .expect("job limits size fits u32"),
            )
        } == 0
        {
            return Err(last_error("configure kill-on-close job"));
        }
        // SAFETY: both borrowed handles remain valid for the call.
        if unsafe { AssignProcessToJobObject(job.handle.as_raw_handle().cast(), process.cast()) }
            == 0
        {
            return Err(last_error("assign process to kill-on-close job"));
        }
        verify_process_image(process, expected_image)?;
        Ok(job)
    }

    pub(super) fn assign_verify_and_resume(
        process: RawHandle,
        process_id: u32,
        expected_image: FileIdentity,
    ) -> Result<Self, WindowsNativeError> {
        let job = Self::assign_and_verify(process, process_id, expected_image)?;
        resume_suspended_process(process_id)?;
        Ok(job)
    }

    pub(super) fn terminate(&self) -> Result<(), WindowsNativeError> {
        // SAFETY: the Job Object remains owned for the call.
        if unsafe { TerminateJobObject(self.handle.as_raw_handle().cast(), 1) } == 0 {
            Err(last_error("terminate process job"))
        } else {
            Ok(())
        }
    }

    pub(super) fn active_processes(&self) -> Result<u32, WindowsNativeError> {
        job_accounting::active_processes(&self.handle)
    }
}

fn verify_process_image(
    process: RawHandle,
    expected_image: FileIdentity,
) -> Result<(), WindowsNativeError> {
    let mut buffer = vec![0_u16; 32_768];
    let mut length = u32::try_from(buffer.len()).expect("Windows path bound fits u32");
    // SAFETY: the output buffer is writable for the advertised length and the process
    // handle remains borrowed for this query.
    if unsafe {
        QueryFullProcessImageNameW(process.cast(), 0, buffer.as_mut_ptr(), &raw mut length)
    } == 0
    {
        return Err(last_error("query suspended process image"));
    }
    let length = usize::try_from(length).map_err(|_| WindowsNativeError::IdentityChanged)?;
    if length == 0 || length > buffer.len() {
        return Err(WindowsNativeError::IdentityChanged);
    }
    let image = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length]));
    let binding = open_bound(&image, BoundKind::File)?;
    if binding.identity != expected_image {
        return Err(WindowsNativeError::IdentityChanged);
    }
    binding.revalidate()
}

pub(super) fn resume_suspended_process(process_id: u32) -> Result<(), WindowsNativeError> {
    // SAFETY: snapshot creation has no borrowed pointer arguments.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(last_error("snapshot suspended process threads"));
    }
    // SAFETY: the valid snapshot handle transfers to OwnedHandle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot.cast()) };
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    entry.dwSize = u32::try_from(size_of::<THREADENTRY32>()).expect("thread entry size fits u32");
    let mut thread_id = None;
    // SAFETY: entry is initialized with the documented structure size.
    let mut available =
        unsafe { Thread32First(snapshot.as_raw_handle().cast(), &raw mut entry) } != 0;
    while available {
        if entry.th32OwnerProcessID == process_id && thread_id.replace(entry.th32ThreadID).is_some()
        {
            return Err(WindowsNativeError::IdentityChanged);
        }
        // SAFETY: the snapshot and writable entry remain valid for iteration.
        available = unsafe { Thread32Next(snapshot.as_raw_handle().cast(), &raw mut entry) } != 0;
    }
    let thread_id = thread_id.ok_or(WindowsNativeError::IdentityChanged)?;
    // SAFETY: the selected thread ID belongs to the still-suspended child.
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
    if thread.is_null() {
        return Err(last_error("open suspended process thread"));
    }
    // SAFETY: OpenThread returned one newly owned non-null handle.
    let thread = unsafe { OwnedHandle::from_raw_handle(thread.cast()) };
    // SAFETY: the thread handle includes THREAD_SUSPEND_RESUME.
    if unsafe { ResumeThread(thread.as_raw_handle().cast()) } != 1 {
        return Err(WindowsNativeError::IdentityChanged);
    }
    Ok(())
}

pub(super) fn validate_named_pipe_client(
    pipe: RawHandle,
    expected_process_id: u32,
) -> Result<(), WindowsNativeError> {
    validate_named_pipe_peer(pipe, expected_process_id, true)
}

pub(super) fn validate_named_pipe_server(
    pipe: RawHandle,
    expected_process_id: u32,
) -> Result<(), WindowsNativeError> {
    validate_named_pipe_peer(pipe, expected_process_id, false)
}

fn validate_named_pipe_peer(
    pipe: RawHandle,
    expected_process_id: u32,
    client: bool,
) -> Result<(), WindowsNativeError> {
    if expected_process_id == 0 {
        return Err(WindowsNativeError::InvalidInput);
    }
    let mut process_id = 0;
    // SAFETY: the output PID pointer is valid and the pipe handle remains borrowed.
    let result = unsafe {
        if client {
            GetNamedPipeClientProcessId(pipe.cast(), &raw mut process_id)
        } else {
            GetNamedPipeServerProcessId(pipe.cast(), &raw mut process_id)
        }
    };
    if result == 0 {
        return Err(last_error("validate named-pipe peer"));
    }
    if process_id != expected_process_id {
        return Err(WindowsNativeError::IdentityChanged);
    }
    Ok(())
}

pub(super) fn install_bootstrap_pipe_as_standard_io(
    pipe: RawHandle,
) -> Result<(), WindowsNativeError> {
    // SAFETY: SetStdHandle borrows but does not close the caller-owned pipe handle.
    if unsafe {
        SetStdHandle(STD_INPUT_HANDLE, pipe.cast()) != 0
            && SetStdHandle(STD_OUTPUT_HANDLE, pipe.cast()) != 0
    } {
        Ok(())
    } else {
        Err(last_error("install bootstrap named pipe"))
    }
}

impl BoundPathInner {
    #[cfg(test)]
    pub(super) fn retained_ancestor_count(&self) -> usize {
        self.ancestors.len()
    }

    pub(super) fn revalidate(&self) -> Result<(), WindowsNativeError> {
        let current = enrolled::reopen(self, &self.canonical_path, self.kind, GENERIC_READ)?;
        if current.identity != self.identity || file_identity(&self.file)? != self.identity {
            return Err(WindowsNativeError::IdentityChanged);
        }
        if current.ancestors.len() != self.ancestors.len() {
            return Err(WindowsNativeError::IdentityChanged);
        }
        for (index, (actual, expected)) in current.ancestors.iter().zip(&self.ancestors).enumerate()
        {
            let unchanged = if index == 0 && self.appcontainer_scope.is_none() {
                root_file_identity(actual)? == root_file_identity(expected)?
            } else {
                file_identity(actual)? == file_identity(expected)?
            };
            if !unchanged {
                return Err(WindowsNativeError::IdentityChanged);
            }
        }
        Ok(())
    }

    pub(super) fn validate_private_owner_dacl(&self) -> Result<(), WindowsNativeError> {
        validate_private_owner_dacl(&self.file)
    }

    pub(super) fn validate_ancestor_namespace_authority(&self) -> Result<(), WindowsNativeError> {
        self.ancestors
            .iter()
            .try_for_each(validate_namespace_owner_dacl)
    }

    pub(super) fn validate_namespace_authority(&self) -> Result<(), WindowsNativeError> {
        self.validate_ancestor_namespace_authority()?;
        validate_namespace_owner_dacl(&self.file)
    }

    pub(super) fn validate_immutable_directory_dacl(&self) -> Result<(), WindowsNativeError> {
        if !matches!(self.kind, BoundKind::Directory) {
            return Err(WindowsNativeError::InvalidInput);
        }
        // Ancestors must protect the existing path from replacement. Requiring
        // them to forbid creation of unrelated siblings rejects ordinary Windows
        // volume roots (Authenticated Users may create new directories there).
        // The actual component root and every inventoried child directory retain
        // the stricter rule that forbids untrusted additions within the payload.
        self.validate_ancestor_namespace_authority()?;
        validate_owner_dacl(&self.file, DaclValidation::ImmutableDirectory)
    }
}

pub(super) fn open_bound(
    path: &Path,
    kind: BoundKind,
) -> Result<BoundPathInner, WindowsNativeError> {
    open_bound_with_access(path, kind, GENERIC_READ, false)
}

pub(super) fn open_bound_immutable_file(path: &Path) -> Result<BoundPathInner, WindowsNativeError> {
    open_bound_with_access(path, BoundKind::File, GENERIC_READ, true)
}

pub(super) fn open_bound_stable_directory(
    path: &Path,
) -> Result<BoundPathInner, WindowsNativeError> {
    // Metadata-only opens do not take part in the kernel's share-access check.
    open_bound_with_access(path, BoundKind::Directory, FILE_TRAVERSE, true)
}

pub(super) fn open_bound_file_read_write(
    path: &Path,
) -> Result<BoundPathInner, WindowsNativeError> {
    open_bound_with_access(
        path,
        BoundKind::File,
        GENERIC_READ | FILE_GENERIC_WRITE,
        false,
    )
}

fn open_bound_with_access(
    path: &Path,
    kind: BoundKind,
    file_access: u32,
    immutable: bool,
) -> Result<BoundPathInner, WindowsNativeError> {
    open_bound_with_mode(path, kind, file_access, immutable, false)
}

pub(super) fn open_bound_appcontainer_directory(
    path: &Path,
) -> Result<BoundPathInner, WindowsNativeError> {
    open_bound_with_mode(path, BoundKind::Directory, GENERIC_READ, false, true)
}

pub(super) fn open_bound_appcontainer_file(
    path: &Path,
) -> Result<BoundPathInner, WindowsNativeError> {
    let bound = open_bound_with_mode(path, BoundKind::File, GENERIC_READ, false, true)?;
    if file_link_count(&bound.file)? != 1 {
        return Err(WindowsNativeError::UnsafePermissions);
    }
    Ok(bound)
}

pub(super) fn remove_bound_appcontainer_file(
    bound: &BoundPathInner,
) -> Result<(), WindowsNativeError> {
    if !bound.appcontainer || !matches!(bound.kind, BoundKind::File) {
        return Err(WindowsNativeError::InvalidInput);
    }
    let package = AppContainerPrincipal::of_current()?;
    validate_owner_dacl(
        &bound.file,
        DaclValidation::PrivateAppContainerFile(package.package_sid()),
    )?;
    if file_identity(&bound.file)? != bound.identity {
        return Err(WindowsNativeError::IdentityChanged);
    }
    // A previously acknowledged POSIX unlink remains repeatable while the exact
    // file handle is retained. Zero links is kernel evidence, not path absence.
    if file_information(&bound.file)?.nNumberOfLinks == 0 {
        return Ok(());
    }
    bound.revalidate()?;
    let deletion = enrolled::reopen(
        bound,
        &bound.canonical_path,
        BoundKind::File,
        GENERIC_READ | DELETE,
    )?;
    file_retirement::unlink(bound, deletion)
}

fn open_bound_with_mode(
    path: &Path,
    kind: BoundKind,
    file_access: u32,
    immutable: bool,
    appcontainer: bool,
) -> Result<BoundPathInner, WindowsNativeError> {
    let principal = if appcontainer {
        Some(AppContainerPrincipal::of_current()?)
    } else {
        None
    };
    if !path.is_absolute()
        || path.parent().is_none()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(WindowsNativeError::InvalidInput);
    }
    let mut ancestors = Vec::new();
    let mut candidate = PathBuf::new();
    let components = path.components().collect::<Vec<_>>();
    for (index, component) in components.iter().enumerate() {
        candidate.push(component.as_os_str());
        // A verbatim or UNC prefix can report itself as rooted before its RootDir
        // component is consumed. Open exactly the RootDir once so ancestor index zero
        // always retains the volume or share root, including during canonical reopens.
        if matches!(*component, std::path::Component::Prefix(_)) || !candidate.has_root() {
            continue;
        }
        let leaf = index + 1 == components.len();
        let component_kind = if leaf { kind } else { BoundKind::Directory };
        let pin_directory = immutable && matches!(kind, BoundKind::Directory);
        let opened = open_exact(
            &candidate,
            component_kind,
            if leaf || pin_directory { file_access } else { 0 },
            immutable,
            !appcontainer || leaf,
        )
        .inspect_err(|_| {
            #[cfg(debug_assertions)]
            if appcontainer {
                eprintln!(
                    "native Windows profile rejection phase=walk component_index={index} leaf={leaf}"
                );
            }
        })?;
        if leaf {
            if let Some(principal) = &principal {
                validate_owner_dacl(
                    &opened,
                    if matches!(kind, BoundKind::File) {
                        DaclValidation::PrivateAppContainerFile(principal.package_sid())
                    } else {
                        DaclValidation::PrivateAppContainer(principal.package_sid())
                    },
                )?;
            }
            let canonical_path =
                fs::canonicalize(path).map_err(|source| WindowsNativeError::Io {
                    operation: "canonicalize bound path",
                    source,
                })?;
            let identity = file_identity(&opened)?;
            return Ok(BoundPathInner {
                file: opened,
                canonical_path,
                identity,
                ancestors,
                kind,
                immutable,
                appcontainer,
                appcontainer_scope: None,
            });
        }
        ancestors.push(opened);
    }
    Err(WindowsNativeError::InvalidInput)
}

fn open_exact(
    path: &Path,
    kind: BoundKind,
    file_access: u32,
    immutable: bool,
    metadata_access: bool,
) -> Result<File, WindowsNativeError> {
    let mut options = OpenOptions::new();
    let data_access = if matches!(kind, BoundKind::File) || file_access != GENERIC_READ {
        file_access
    } else {
        0
    };
    options
        .access_mode(if metadata_access {
            FILE_READ_ATTRIBUTES | READ_CONTROL | data_access
        } else {
            0
        })
        .share_mode(if immutable {
            if matches!(kind, BoundKind::File) {
                FILE_SHARE_READ
            } else {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            }
        } else {
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        })
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if matches!(kind, BoundKind::Directory) {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        );
    let file = options
        .open(path)
        .map_err(|source| WindowsNativeError::Io {
            operation: "open path without following reparse points",
            source,
        })?;
    check_component_kind(&file, kind)?;
    Ok(file)
}

fn check_component_kind(file: &File, kind: BoundKind) -> Result<(), WindowsNativeError> {
    let information = file_information(file)?;
    if information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(WindowsNativeError::ReparsePoint);
    }
    let directory = information.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if directory != matches!(kind, BoundKind::Directory) {
        return Err(WindowsNativeError::InvalidInput);
    }
    Ok(())
}

struct LocalSecurityDescriptor(*mut core::ffi::c_void);

impl Drop for LocalSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: GetSecurityInfo allocates the descriptor with LocalAlloc and
            // transfers exactly one LocalFree obligation to the caller.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

struct LocalAcl(*mut windows_sys::Win32::Security::ACL);

impl Drop for LocalAcl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: SetEntriesInAclW allocates the ACL with LocalAlloc and transfers
            // exactly one LocalFree obligation to the caller.
            unsafe {
                LocalFree(self.0.cast());
            }
        }
    }
}

#[derive(Clone, Copy)]
enum DaclValidation {
    Private,
    PrivateAppContainer(PSID),
    PrivateAppContainerFile(PSID),
    NamespaceAuthority,
    ImmutableDirectory,
}

const NAMESPACE_MUTATION_RIGHTS: u32 = 0x0000_0040 // FILE_DELETE_CHILD
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x1000_0000; // GENERIC_ALL
const INHERIT_ONLY_ACE_FLAG: u8 = 0x08;
const DIRECTORY_MUTATION_RIGHTS: u32 = NAMESPACE_MUTATION_RIGHTS
    | 0x0000_0002 // FILE_ADD_FILE
    | 0x0000_0004 // FILE_ADD_SUBDIRECTORY
    | 0x0000_0010 // FILE_WRITE_EA
    | 0x0000_0100 // FILE_WRITE_ATTRIBUTES
    | 0x4000_0000; // GENERIC_WRITE

fn validate_private_owner_dacl(file: &File) -> Result<(), WindowsNativeError> {
    validate_owner_dacl(file, DaclValidation::Private)
}

fn validate_namespace_owner_dacl(file: &File) -> Result<(), WindowsNativeError> {
    validate_owner_dacl(file, DaclValidation::NamespaceAuthority)
}

fn validate_owner_dacl(file: &File, validation: DaclValidation) -> Result<(), WindowsNativeError> {
    let current_user_storage = current_user_sid()?;
    let current_user = current_user_storage.as_ptr().cast_mut().cast();
    let mut owner: PSID = null_mut();
    let mut dacl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: the file handle includes READ_CONTROL; output pointers are valid and
    // the returned descriptor remains alive until all borrowed SIDs are inspected.
    let result = unsafe {
        GetSecurityInfo(
            file.as_raw_handle().cast(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            null_mut(),
            &raw mut dacl,
            null_mut(),
            &raw mut descriptor,
        )
    };
    if result != NO_ERROR {
        return Err(WindowsNativeError::Io {
            operation: "query owner and DACL",
            source: std::io::Error::from_raw_os_error(i32::try_from(result).unwrap_or(i32::MAX)),
        });
    }
    let _descriptor = LocalSecurityDescriptor(descriptor);
    if matches!(validation, DaclValidation::PrivateAppContainer(_)) {
        let mut control = 0;
        let mut revision = 0;
        // SAFETY: the queried descriptor is retained and outputs are valid.
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0
            || control & SE_DACL_PROTECTED == 0
        {
            return Err(WindowsNativeError::UnsafePermissions);
        }
    }
    let local_system = well_known_sid(WinLocalSystemSid)?;
    let administrators = well_known_sid(WinBuiltinAdministratorsSid)?;
    let trusted_installer = trusted_installer_sid();
    let owner_rights = well_known_sid(WinCreatorOwnerRightsSid)?;
    // Elevated Windows tokens can use BUILTIN\Administrators as the default owner
    // for newly inherited child objects. All accepted owners are already the only
    // principals permitted by the private DACL.
    if owner.is_null()
        || dacl.is_null()
        || unsafe { IsValidSid(owner) } == 0
        || !(sid_is_one_of(
            owner,
            current_user,
            local_system.as_ptr().cast_mut().cast(),
            administrators.as_ptr().cast_mut().cast(),
        ) || matches!(
            validation,
            DaclValidation::NamespaceAuthority | DaclValidation::ImmutableDirectory
        ) && sid_matches(owner, trusted_installer.as_ptr().cast_mut().cast()))
    {
        return Err(WindowsNativeError::UnsafePermissions);
    }
    // SAFETY: dacl points inside the live security descriptor and therefore its
    // fixed header can be read for the descriptor lifetime.
    let ace_count = unsafe { (*dacl).AceCount };
    let mut package_granted = false;
    for index in 0..u32::from(ace_count) {
        let mut ace = null_mut();
        // SAFETY: the DACL is valid and GetAce bounds-checks the requested index.
        if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 || ace.is_null() {
            return Err(last_error("inspect DACL entry"));
        }
        // SAFETY: a successful GetAce returns at least one ACE_HEADER.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if matches!(validation, DaclValidation::NamespaceAuthority)
            && header.AceFlags & INHERIT_ONLY_ACE_FLAG != 0
        {
            continue;
        }
        match u32::from(header.AceType) {
            ACCESS_ALLOWED_ACE_TYPE => {
                if usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>() {
                    return Err(WindowsNativeError::UnsafePermissions);
                }
                // SAFETY: the header size was checked for ACCESS_ALLOWED_ACE and
                // SidStart is the documented start of its variable-size SID.
                let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                let sid = std::ptr::addr_of!(allowed.SidStart).cast_mut().cast();
                if let DaclValidation::PrivateAppContainer(package)
                | DaclValidation::PrivateAppContainerFile(package) = validation
                    && unsafe { IsValidSid(sid) } != 0
                    && sid_matches(sid, package)
                {
                    if allowed.Mask & (0x0004_0000 | 0x0008_0000 | 0x1000_0000) != 0 {
                        return Err(WindowsNativeError::UnsafePermissions);
                    }
                    let required =
                        if matches!(validation, DaclValidation::PrivateAppContainerFile(_)) {
                            GENERIC_READ | 0x0002_0000
                        } else {
                            appcontainer::PACKAGE_PROFILE_RIGHTS
                        };
                    let read_granted = allowed.Mask & FILE_GENERIC_READ == FILE_GENERIC_READ
                        || allowed.Mask & GENERIC_READ != 0;
                    package_granted |= header.AceFlags & INHERIT_ONLY_ACE_FLAG == 0
                        && if matches!(validation, DaclValidation::PrivateAppContainerFile(_)) {
                            read_granted
                                && (allowed.Mask & 0x0002_0000 != 0
                                    || allowed.Mask & GENERIC_READ != 0)
                        } else {
                            allowed.Mask & required == required
                        };
                    continue;
                }
                let trusted = unsafe { IsValidSid(sid) } != 0
                    && (sid_is_one_of(
                        sid,
                        current_user,
                        local_system.as_ptr().cast_mut().cast(),
                        administrators.as_ptr().cast_mut().cast(),
                    ) || matches!(
                        validation,
                        DaclValidation::NamespaceAuthority | DaclValidation::ImmutableDirectory
                    ) && (sid_matches(sid, trusted_installer.as_ptr().cast_mut().cast())
                        // OWNER RIGHTS represents only the file's current owner,
                        // already validated above. Python's private Windows stage
                        // uses this SID; it is not a grant to an arbitrary user.
                        || sid_matches(sid, owner_rights.as_ptr().cast_mut().cast())));
                if !trusted
                    && (matches!(
                        validation,
                        DaclValidation::Private
                            | DaclValidation::PrivateAppContainer(_)
                            | DaclValidation::PrivateAppContainerFile(_)
                    ) || allowed.Mask
                        & if matches!(validation, DaclValidation::ImmutableDirectory) {
                            DIRECTORY_MUTATION_RIGHTS
                        } else {
                            NAMESPACE_MUTATION_RIGHTS
                        }
                        != 0)
                {
                    return Err(WindowsNativeError::UnsafePermissions);
                }
            }
            ACCESS_DENIED_ACE_TYPE => {}
            _ => return Err(WindowsNativeError::UnsafePermissions),
        }
    }
    if matches!(
        validation,
        DaclValidation::PrivateAppContainer(_) | DaclValidation::PrivateAppContainerFile(_)
    ) {
        if !package_granted {
            return Err(WindowsNativeError::UnsafePermissions);
        }
        mandatory::validate_low_label(file)?;
    }
    Ok(())
}

pub(super) fn validate_private_appcontainer_dacl(file: &File) -> Result<(), WindowsNativeError> {
    let principal = AppContainerPrincipal::of_current()?;
    validate_owner_dacl(
        file,
        DaclValidation::PrivateAppContainer(principal.package_sid()),
    )
}

pub(super) fn validate_low_integrity_label(file: &File) -> Result<(), WindowsNativeError> {
    mandatory::validate_low_label(file)
}

fn current_user_sid() -> Result<Box<[u8; SECURITY_MAX_SID_SIZE as usize]>, WindowsNativeError> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess is always valid and token receives one owned handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(last_error("open process token"));
    }
    // SAFETY: ownership of the non-null token handle transfers to OwnedHandle.
    let token = unsafe { OwnedHandle::from_raw_handle(token.cast()) };
    let mut required = 0;
    // SAFETY: the first call intentionally queries the required bounded size.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle().cast(),
            TokenUser,
            null_mut(),
            0,
            &raw mut required,
        );
    }
    if required < u32::try_from(size_of::<TOKEN_USER>()).expect("TOKEN_USER size fits u32")
        || required > 64 * 1024
    {
        return Err(WindowsNativeError::UnsafePermissions);
    }
    let mut buffer = vec![
        0_u8;
        usize::try_from(required)
            .map_err(|_| { WindowsNativeError::UnsafePermissions })?
    ];
    // SAFETY: the output buffer has exactly the queried size and the token remains open.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle().cast(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            required,
            &raw mut required,
        )
    } == 0
    {
        return Err(last_error("query process token user"));
    }
    // SAFETY: GetTokenInformation wrote TOKEN_USER at the buffer start; unaligned
    // read avoids assuming Vec<u8> alignment. The SID itself is token-owned and
    // remains valid only while this function's OwnedHandle is alive.
    let user = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
    if user.User.Sid.is_null() || unsafe { IsValidSid(user.User.Sid) } == 0 {
        return Err(WindowsNativeError::UnsafePermissions);
    }
    // Copy into a stable, self-contained well-bounded buffer before the token closes.
    let length = unsafe { windows_sys::Win32::Security::GetLengthSid(user.User.Sid) };
    if length == 0 || length > SECURITY_MAX_SID_SIZE {
        return Err(WindowsNativeError::UnsafePermissions);
    }
    let mut copied = Box::new([0_u8; SECURITY_MAX_SID_SIZE as usize]);
    if unsafe {
        windows_sys::Win32::Security::CopySid(
            SECURITY_MAX_SID_SIZE,
            copied.as_mut_ptr().cast(),
            user.User.Sid,
        )
    } == 0
    {
        return Err(last_error("copy process token user SID"));
    }
    Ok(copied)
}

fn well_known_sid(
    kind: i32,
) -> Result<Box<[u8; SECURITY_MAX_SID_SIZE as usize]>, WindowsNativeError> {
    let mut sid = Box::new([0_u8; SECURITY_MAX_SID_SIZE as usize]);
    let mut length = SECURITY_MAX_SID_SIZE;
    // SAFETY: the destination has SECURITY_MAX_SID_SIZE bytes and the domain is null
    // for machine-independent built-in well-known SIDs.
    if unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &raw mut length) }
        == 0
    {
        return Err(last_error("create well-known SID"));
    }
    Ok(sid)
}

fn trusted_installer_sid() -> [u8; 32] {
    // NT SERVICE\TrustedInstaller is the fixed service SID
    // S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464.
    let mut sid = [0_u8; 32];
    sid[0] = 1;
    sid[1] = 6;
    sid[7] = 5;
    for (index, authority) in [
        80_u32,
        956_008_885,
        3_418_522_649,
        1_831_038_044,
        1_853_292_631,
        2_271_478_464,
    ]
    .into_iter()
    .enumerate()
    {
        let start = 8 + index * 4;
        sid[start..start + 4].copy_from_slice(&authority.to_le_bytes());
    }
    sid
}

fn sid_matches(sid: PSID, candidate: PSID) -> bool {
    // SAFETY: callers supply SIDs validated by Windows or the fixed TrustedInstaller SID.
    unsafe { EqualSid(sid, candidate) != 0 }
}

fn sid_is_one_of(sid: PSID, first: PSID, second: PSID, third: PSID) -> bool {
    // SAFETY: every argument was validated or created by the Windows SID APIs and
    // remains alive for this comparison.
    sid_matches(sid, first) || sid_matches(sid, second) || sid_matches(sid, third)
}

fn file_information(file: &File) -> Result<BY_HANDLE_FILE_INFORMATION, WindowsNativeError> {
    // SAFETY: the output points to an initialized structure and the borrowed File keeps
    // the HANDLE valid for the call. This legacy query is supported across the Windows
    // filesystems used by Colossus and still describes the retained no-follow handle.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &raw mut info) };
    if result == 0 {
        Err(last_error("query file information"))
    } else {
        Ok(info)
    }
}

pub(super) fn file_identity(file: &File) -> Result<FileIdentity, WindowsNativeError> {
    // SAFETY: the output points to an initialized fixed-size structure for the exact
    // information class and the borrowed File keeps the HANDLE valid for the call.
    let mut info: FILE_ID_INFO = unsafe { zeroed() };
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle().cast(),
            FileIdInfo,
            (&raw mut info).cast(),
            u32::try_from(size_of::<FILE_ID_INFO>()).expect("structure size fits u32"),
        )
    };
    if result == 0 {
        Err(last_error("query file identity"))
    } else {
        Ok(FileIdentity {
            volume_serial_number: info.VolumeSerialNumber,
            file_id: info.FileId.Identifier,
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct RootFileIdentity {
    volume_serial_number: u32,
    file_index: u64,
}

fn root_file_identity(file: &File) -> Result<RootFileIdentity, WindowsNativeError> {
    // Volume roots on hosted filesystems may not implement FileIdInfo, but the legacy
    // retained-handle query still supplies a stable volume serial and 64-bit file index.
    // Leaves and non-root ancestors continue to require the stronger 128-bit FileIdInfo.
    let info = file_information(file)?;
    Ok(RootFileIdentity {
        volume_serial_number: info.dwVolumeSerialNumber,
        file_index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    })
}

pub(super) fn file_link_count(file: &File) -> Result<u64, WindowsNativeError> {
    let info = file_information(file)?;
    if info.nNumberOfLinks == 0 {
        return Err(WindowsNativeError::InvalidInput);
    }
    Ok(u64::from(info.nNumberOfLinks))
}

fn last_error(operation: &'static str) -> WindowsNativeError {
    WindowsNativeError::Io {
        operation,
        source: std::io::Error::last_os_error(),
    }
}
