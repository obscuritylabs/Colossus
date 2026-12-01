use super::{ResourceLimitViolation, SandboxedChild, SpawnRequest, WindowsProcessError};
use crate::api::SandboxedChildParts;
use std::{
    ffi::{OsStr, c_void},
    fs::File,
    mem::{size_of, zeroed},
    os::windows::{ffi::OsStrExt as _, io::FromRawHandle as _},
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL,
        INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_FAILED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    NetworkManagement::WindowsFilteringPlatform::{
        FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0,
        FWP_MATCH_EQUAL, FWP_SID, FWP_UINT8, FWP_UINT16, FWP_UINT64, FWP_V4_ADDR_AND_MASK,
        FWP_V4_ADDR_MASK, FWP_VALUE0, FWP_VALUE0_0, FWPM_ACTION0, FWPM_CONDITION_ALE_PACKAGE_ID,
        FWPM_CONDITION_IP_PROTOCOL, FWPM_CONDITION_IP_REMOTE_ADDRESS,
        FWPM_CONDITION_IP_REMOTE_PORT, FWPM_DISPLAY_DATA0, FWPM_FILTER_CONDITION0, FWPM_FILTER0,
        FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_SESSION_FLAG_DYNAMIC,
        FWPM_SESSION0, FWPM_SUBLAYER0, FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0,
        FwpmSubLayerAdd0,
    },
    Security::{
        Authorization::ConvertStringSidToSidW, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
        SID,
    },
    System::{
        IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED},
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
            JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
            JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
            JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
            JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_UI_RESTRICTIONS,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECT_LIMIT_VIOLATION_INFORMATION_2,
            JobObjectAssociateCompletionPortInformation, JobObjectBasicUIRestrictions,
            JobObjectExtendedLimitInformation, JobObjectLimitViolationInformation2,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Pipes::CreatePipe,
        Rpc::RPC_C_AUTHN_DEFAULT,
        SystemServices::{
            JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT, JOB_OBJECT_MSG_JOB_MEMORY_LIMIT,
            JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT,
        },
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};
use windows_sys::core::GUID;

pub(super) mod bootstrap;
mod channels;
pub(crate) mod context;
pub(super) mod tree;

pub(super) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(handle: HANDLE, operation: &'static str) -> Result<Self, WindowsProcessError> {
        if handle.is_null() {
            Err(last_error(operation))
        } else {
            Ok(Self(handle))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    pub(super) fn borrow(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        // SAFETY: uniquely owned kernel handle remains live for this self borrow.
        unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(self.0.cast()) }
    }

    fn into_file(self) -> File {
        let handle = self.0;
        std::mem::forget(self);
        // SAFETY: ownership of a valid, uniquely owned HANDLE is transferred to File.
        unsafe { File::from_raw_handle(handle.cast()) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: this guard uniquely owns the non-null HANDLE.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) struct NetworkGuard(HANDLE);

impl NetworkGuard {
    pub(super) fn retire(&mut self) -> Result<(), WindowsProcessError> {
        if self.0.is_null() {
            return Ok(());
        }
        // SAFETY: the guard retains this exact dynamic-session engine handle.
        let status = unsafe { FwpmEngineClose0(self.0) };
        if status != 0 {
            return Err(code_error("FwpmEngineClose0", status));
        }
        self.0 = null_mut();
        Ok(())
    }
    fn install(
        appcontainer_sid: PSID,
        proxy_port: u16,
        identity: u128,
    ) -> Result<Self, WindowsProcessError> {
        let guard = Self::open(identity)?;
        guard.configure(appcontainer_sid, proxy_port, identity)?;
        Ok(guard)
    }

    fn open(identity: u128) -> Result<Self, WindowsProcessError> {
        let session_name = wide(OsStr::new("Colossus AppContainer proxy-only session"));
        // SAFETY: zero is the documented initial state for an FWPM session.
        let mut session: FWPM_SESSION0 = unsafe { zeroed() };
        session.sessionKey = derived_guid(identity, 0x10);
        session.displayData = FWPM_DISPLAY_DATA0 {
            name: session_name.as_ptr().cast_mut(),
            description: null_mut(),
        };
        session.flags = FWPM_SESSION_FLAG_DYNAMIC;
        session.txnWaitTimeoutInMSec = 5_000;
        let mut engine = null_mut();
        // SAFETY: all optional pointers are null and engine is a valid output pointer.
        let result = unsafe {
            FwpmEngineOpen0(
                null(),
                RPC_C_AUTHN_DEFAULT as u32,
                null(),
                &raw const session,
                &raw mut engine,
            )
        };
        if result != 0 {
            return Err(code_error("FwpmEngineOpen0", result));
        }
        Ok(Self(engine))
    }

    fn configure(
        &self,
        appcontainer_sid: PSID,
        proxy_port: u16,
        identity: u128,
    ) -> Result<(), WindowsProcessError> {
        let sublayer_name = wide(OsStr::new("Colossus AppContainer proxy-only filters"));
        let sublayer_key = derived_guid(identity, 0x20);
        // SAFETY: zero is the documented initial state for an FWPM sublayer.
        let mut sublayer: FWPM_SUBLAYER0 = unsafe { zeroed() };
        sublayer.subLayerKey = sublayer_key;
        sublayer.displayData = FWPM_DISPLAY_DATA0 {
            name: sublayer_name.as_ptr().cast_mut(),
            description: null_mut(),
        };
        sublayer.weight = u16::MAX;
        // SAFETY: the engine is live and WFP copies the supplied sublayer structure.
        let result = unsafe { FwpmSubLayerAdd0(self.0, &raw const sublayer, null_mut()) };
        if result != 0 {
            return Err(code_error("FwpmSubLayerAdd0", result));
        }

        let package = package_condition(appcontainer_sid);
        let protocol = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_PROTOCOL,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_UINT8,
                Anonymous: FWP_CONDITION_VALUE0_0 { uint8: 6 },
            },
        };
        let mut loopback = FWP_V4_ADDR_AND_MASK {
            addr: u32::from_be_bytes([127, 0, 0, 1]),
            mask: u32::MAX,
        };
        let address = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_V4_ADDR_MASK,
                Anonymous: FWP_CONDITION_VALUE0_0 {
                    v4AddrMask: &raw mut loopback,
                },
            },
        };
        let port = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_PORT,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_UINT16,
                Anonymous: FWP_CONDITION_VALUE0_0 { uint16: proxy_port },
            },
        };
        add_filter(
            self.0,
            derived_guid(identity, 0x31),
            "Colossus allow authenticated proxy",
            FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            sublayer_key,
            &mut [package, protocol, address, port],
            FWP_ACTION_PERMIT,
            15,
        )?;
        add_filter(
            self.0,
            derived_guid(identity, 0x32),
            "Colossus block other IPv4",
            FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            sublayer_key,
            &mut [package_condition(appcontainer_sid)],
            FWP_ACTION_BLOCK,
            1,
        )?;
        add_filter(
            self.0,
            derived_guid(identity, 0x33),
            "Colossus block IPv6",
            FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            sublayer_key,
            &mut [package_condition(appcontainer_sid)],
            FWP_ACTION_BLOCK,
            1,
        )
    }
}

impl Drop for NetworkGuard {
    fn drop(&mut self) {
        // SAFETY: the dynamic WFP engine handle is uniquely owned by this guard. Closing it
        // atomically removes the sublayer and every per-job filter.
        let _ = self.retire();
    }
}

fn package_condition(appcontainer_sid: PSID) -> FWPM_FILTER_CONDITION0 {
    FWPM_FILTER_CONDITION0 {
        fieldKey: FWPM_CONDITION_ALE_PACKAGE_ID,
        matchType: FWP_MATCH_EQUAL,
        conditionValue: FWP_CONDITION_VALUE0 {
            r#type: FWP_SID,
            Anonymous: FWP_CONDITION_VALUE0_0 {
                sid: appcontainer_sid.cast::<SID>(),
            },
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn add_filter(
    engine: HANDLE,
    filter_key: GUID,
    name: &str,
    layer_key: GUID,
    sublayer_key: GUID,
    conditions: &mut [FWPM_FILTER_CONDITION0],
    action_type: u32,
    weight_value: u64,
) -> Result<(), WindowsProcessError> {
    let name = wide(OsStr::new(name));
    let mut weight_value = weight_value;
    // SAFETY: zero is the documented initial state for an FWPM filter.
    let mut filter: FWPM_FILTER0 = unsafe { zeroed() };
    filter.filterKey = filter_key;
    filter.displayData = FWPM_DISPLAY_DATA0 {
        name: name.as_ptr().cast_mut(),
        description: null_mut(),
    };
    filter.layerKey = layer_key;
    filter.subLayerKey = sublayer_key;
    filter.weight = FWP_VALUE0 {
        r#type: FWP_UINT64,
        Anonymous: FWP_VALUE0_0 {
            uint64: &raw mut weight_value,
        },
    };
    filter.numFilterConditions = u32::try_from(conditions.len())
        .map_err(|_| WindowsProcessError::Invalid("too many WFP conditions".into()))?;
    filter.filterCondition = conditions.as_mut_ptr();
    filter.action = FWPM_ACTION0 {
        r#type: action_type,
        ..FWPM_ACTION0::default()
    };
    let mut filter_id = 0_u64;
    // SAFETY: every pointer in filter remains live for the call and WFP copies the object.
    let result = unsafe { FwpmFilterAdd0(engine, &raw const filter, null_mut(), &mut filter_id) };
    if result == 0 {
        Ok(())
    } else {
        Err(code_error("FwpmFilterAdd0", result))
    }
}

fn derived_guid(identity: u128, discriminator: u128) -> GUID {
    GUID::from_u128(identity ^ (0x9d9a_7f44_5183_4f45_8f39_0000_0000_0000 | discriminator))
}

struct LocalSid(PSID);

impl Drop for LocalSid {
    fn drop(&mut self) {
        // SAFETY: ConvertStringSidToSidW allocated this pointer with LocalAlloc.
        unsafe {
            LocalFree(self.0.cast::<c_void>() as HLOCAL);
        }
    }
}

struct AttributeList {
    storage: Vec<usize>,
}

impl AttributeList {
    fn new(count: u32) -> Result<Self, WindowsProcessError> {
        let mut bytes = 0_usize;
        // SAFETY: the first call intentionally queries the required buffer size.
        let result = unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes) };
        // Windows reports ERROR_INSUFFICIENT_BUFFER for the sizing call.
        if result != 0 || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return Err(last_error("InitializeProcThreadAttributeList(size)"));
        }
        let words = bytes.div_ceil(size_of::<usize>());
        let mut storage = vec![0_usize; words];
        // SAFETY: storage is aligned and at least the size returned by the sizing call.
        if unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), count, 0, &mut bytes)
        } == 0
        {
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        Ok(Self { storage })
    }

    fn raw(&mut self) -> *mut c_void {
        self.storage.as_mut_ptr().cast()
    }

    fn set(
        &mut self,
        attribute: usize,
        value: *const c_void,
        bytes: usize,
        operation: &'static str,
    ) -> Result<(), WindowsProcessError> {
        // SAFETY: value remains alive through CreateProcessW and the buffer is initialized.
        if unsafe {
            UpdateProcThreadAttribute(self.raw(), 0, attribute, value, bytes, null_mut(), null())
        } == 0
        {
            Err(last_error(operation))
        } else {
            Ok(())
        }
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: this is the initialized list owned by this guard.
        unsafe {
            DeleteProcThreadAttributeList(self.raw());
        }
    }
}

struct PipeSet {
    child_stdin: OwnedHandle,
    parent_stdin: OwnedHandle,
    parent_stdout: OwnedHandle,
    child_stdout: OwnedHandle,
    parent_stderr: OwnedHandle,
    child_stderr: OwnedHandle,
}

impl PipeSet {
    fn new() -> Result<Self, WindowsProcessError> {
        let (child_stdin, parent_stdin) = pipe("CreatePipe(stdin)")?;
        let (parent_stdout, child_stdout) = pipe("CreatePipe(stdout)")?;
        let (parent_stderr, child_stderr) = pipe("CreatePipe(stderr)")?;
        for (handle, operation) in [
            (&parent_stdin, "SetHandleInformation(stdin)"),
            (&parent_stdout, "SetHandleInformation(stdout)"),
            (&parent_stderr, "SetHandleInformation(stderr)"),
        ] {
            // SAFETY: handle is valid; clearing inheritance does not transfer ownership.
            if unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT, 0) } == 0 {
                return Err(last_error(operation));
            }
        }
        Ok(Self {
            child_stdin,
            parent_stdin,
            parent_stdout,
            child_stdout,
            parent_stderr,
            child_stderr,
        })
    }
}

pub(super) fn spawn(request: &SpawnRequest) -> Result<SandboxedChild, WindowsProcessError> {
    Ok(spawn_with_channels(request, 0)?.child)
}

pub(super) fn spawn_with_channels(
    request: &SpawnRequest,
    count: usize,
) -> Result<crate::SupervisedChild, WindowsProcessError> {
    if count != 0 {
        return context::spawn(request, count);
    }
    let sid_wide = wide(OsStr::new(&request.appcontainer_sid));
    let mut sid: PSID = null_mut();
    // SAFETY: sid_wide is NUL terminated and sid receives a LocalAlloc-owned PSID.
    if unsafe { ConvertStringSidToSidW(sid_wide.as_ptr(), &mut sid) } == 0 {
        return Err(last_error("ConvertStringSidToSidW"));
    }
    let sid = LocalSid(sid);
    let network = match (request.proxy_port, request.network_filter_id) {
        (Some(port), Some(identity)) => Some(NetworkGuard::install(sid.0, port, identity)?),
        (None, None) => None,
        _ => {
            return Err(WindowsProcessError::Invalid(
                "proxy port and network filter identity must be paired".into(),
            ));
        }
    };

    spawn_owned(request, count, Some(sid.0), network)
}

#[cfg(any(
    debug_assertions,
    all(target_arch = "x86_64", feature = "windows-browser-functional-preview")
))]
pub(super) fn spawn_user_browser(
    request: &SpawnRequest,
    count: usize,
) -> Result<crate::SupervisedChild, WindowsProcessError> {
    spawn_owned(request, count, None, None)
}

#[cfg(all(target_arch = "x86_64", feature = "windows-browser-functional-preview"))]
pub(super) fn validate_functional_browser_context() -> Result<(), WindowsProcessError> {
    context::functional_preview::validate_current_context()
}

fn new_job(
    request: &SpawnRequest,
    count: usize,
) -> Result<(OwnedHandle, OwnedHandle), WindowsProcessError> {
    // SAFETY: zero is the documented initial state for these Win32 structures.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_JOB_MEMORY
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    limits.BasicLimitInformation.ActiveProcessLimit = request.max_processes;
    let memory_limit = usize::try_from(request.max_memory_bytes)
        .map_err(|_| WindowsProcessError::Invalid("memory limit overflow".into()))?;
    limits.ProcessMemoryLimit = memory_limit;
    limits.JobMemoryLimit = memory_limit;
    // SAFETY: null security/name pointers request an unnamed default-security Job Object.
    let job = OwnedHandle::new(
        unsafe { CreateJobObjectW(null(), null()) },
        "CreateJobObjectW",
    )?;
    let completion_port = OwnedHandle::new(
        unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) },
        "CreateIoCompletionPort",
    )?;
    let completion = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
        CompletionKey: job.raw(),
        CompletionPort: completion_port.raw(),
    };
    // SAFETY: completion references live handles and has the documented structure layout.
    if unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectAssociateCompletionPortInformation,
            (&raw const completion).cast(),
            u32::try_from(size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>())
                .expect("structure size fits u32"),
        )
    } == 0
    {
        return Err(last_error("SetInformationJobObject(completion port)"));
    }
    // SAFETY: limits has the exact structure required by this information class.
    if unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .expect("structure size fits u32"),
        )
    } == 0
    {
        return Err(last_error("SetInformationJobObject"));
    }
    // Private-channel browser hosts preserve Chromium's own alternate desktops,
    // token restrictions and nested sandbox Jobs. Outer Job UI limits prohibit
    // that initialization (Chromium sandbox/policy/sandbox.cc's alternate-desktop
    // CHECK) and are incompatible with nested Jobs on Windows. Ordinary command
    // launches keep every existing UI restriction. Neither path permits breakaway.
    let ui_restrictions = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    // SAFETY: ui_restrictions has the exact structure required by this information class.
    if count == 0
        && unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectBasicUIRestrictions,
                (&raw const ui_restrictions).cast(),
                u32::try_from(size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>())
                    .expect("structure size fits u32"),
            )
        } == 0
    {
        return Err(last_error("SetInformationJobObject(UI restrictions)"));
    }

    Ok((job, completion_port))
}

fn spawn_owned(
    request: &SpawnRequest,
    count: usize,
    package: Option<PSID>,
    network: Option<NetworkGuard>,
) -> Result<crate::SupervisedChild, WindowsProcessError> {
    let (job, completion_port) = new_job(request, count)?;
    let pipes = PipeSet::new()?;
    let mut inherited = vec![
        pipes.child_stdin.raw(),
        pipes.child_stdout.raw(),
        pipes.child_stderr.raw(),
    ];
    let private_channels = (0..count)
        .map(|_| channels::ChannelPipes::new())
        .collect::<Result<Vec<_>, _>>()?;
    let mut arguments = request.arguments.clone();
    if count != 0 {
        arguments.push("--inherited-browser-pipes".into());
        for channel in &private_channels {
            let handles = channel.child_handles();
            inherited.extend(handles);
            arguments.extend(handles.map(|handle| (handle as usize).to_string()));
        }
    }
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: package.unwrap_or(null_mut()),
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let job_list = [job.raw()];
    let mut attributes = AttributeList::new(2 + u32::from(package.is_some()))?;
    if package.is_some() {
        attributes.set(
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            (&raw mut capabilities).cast(),
            size_of::<SECURITY_CAPABILITIES>(),
            "UpdateProcThreadAttribute(security capabilities)",
        )?;
    }
    attributes.set(
        PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
        job_list.as_ptr().cast(),
        size_of::<HANDLE>(),
        "UpdateProcThreadAttribute(job list)",
    )?;
    attributes.set(
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
        inherited.as_ptr().cast(),
        inherited.len() * size_of::<HANDLE>(),
        "UpdateProcThreadAttribute(handle list)",
    )?;

    // Legacy .NET hosts also read their own module path during startup.
    // Supply an equivalent Win32 spelling only at this launch boundary.
    let image = crate::compatible_process_path(&request.executable).as_os_str();
    let executable = wide(image);
    let command_line_value = windows_command_line(image, &arguments);
    let mut command_line = wide(OsStr::new(&command_line_value));
    if command_line.len() > 32_767 {
        return Err(WindowsProcessError::Invalid(
            "Windows command line exceeds 32766 UTF-16 code units".into(),
        ));
    }
    let cwd = wide_process_path(&request.cwd);
    let environment = environment_block(&request.environment);
    if environment.len() > 32_767 {
        return Err(WindowsProcessError::Invalid(
            "Windows environment block exceeds 32767 UTF-16 code units".into(),
        ));
    }
    // SAFETY: zero is the documented initial state for startup/process information.
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb =
        u32::try_from(size_of::<STARTUPINFOEXW>()).expect("structure size fits u32");
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = pipes.child_stdin.raw();
    startup.StartupInfo.hStdOutput = pipes.child_stdout.raw();
    startup.StartupInfo.hStdError = pipes.child_stderr.raw();
    startup.lpAttributeList = attributes.raw();
    // SAFETY: zero is the documented initial state for process information.
    let mut process_info: PROCESS_INFORMATION = unsafe { zeroed() };
    // SAFETY: every pointer references a live, correctly terminated buffer through this call.
    if unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            (&raw mut startup.StartupInfo),
            &mut process_info,
        )
    } == 0
    {
        return Err(last_error("CreateProcessW"));
    }
    let process = OwnedHandle::new(process_info.hProcess, "CreateProcessW(process handle)")?;
    let thread = OwnedHandle::new(process_info.hThread, "CreateProcessW(thread handle)")?;
    drop(thread);

    let PipeSet {
        child_stdin,
        parent_stdin,
        parent_stdout,
        child_stdout,
        parent_stderr,
        child_stderr,
    } = pipes;
    drop(child_stdin);
    drop(child_stdout);
    drop(child_stderr);
    let child = SandboxedChild::from_parts(SandboxedChildParts {
        pid: process_info.dwProcessId,
        stdin: parent_stdin.into_file(),
        stdout: parent_stdout.into_file(),
        stderr: parent_stderr.into_file(),
        process,
        job,
        completion_port,
        network,
        context: None,
    });
    Ok(crate::SupervisedChild {
        child,
        channels: private_channels
            .into_iter()
            .map(channels::ChannelPipes::into_parent)
            .collect(),
    })
}

pub(super) fn wait_tree_timeout(
    job: &OwnedHandle,
    timeout: Duration,
) -> Result<bool, WindowsProcessError> {
    use windows_sys::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
    };
    let deadline = std::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| WindowsProcessError::Invalid("Job exit deadline overflow".into()))?;
    loop {
        // SAFETY: zero is the documented initial state for this query structure.
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
        // SAFETY: retained Job handle and exactly sized writable query buffer.
        if unsafe {
            QueryInformationJobObject(
                job.raw(),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(last_error("QueryInformationJobObject(active processes)"));
        }
        if accounting.ActiveProcesses == 0 {
            return Ok(true);
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10).min(deadline - now));
    }
}

pub(super) fn wait_timeout(
    process: &OwnedHandle,
    timeout: Duration,
) -> Result<Option<u32>, WindowsProcessError> {
    let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: process is a live process handle owned by the child guard.
    match unsafe { WaitForSingleObject(process.raw(), milliseconds) } {
        WAIT_OBJECT_0 => {
            let mut code = 0_u32;
            // SAFETY: process is signaled and code points to initialized writable memory.
            if unsafe { GetExitCodeProcess(process.raw(), &mut code) } == 0 {
                Err(last_error("GetExitCodeProcess"))
            } else {
                Ok(Some(code))
            }
        }
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(last_error("WaitForSingleObject")),
        _ => Err(WindowsProcessError::Invalid(
            "WaitForSingleObject returned an unexpected value".into(),
        )),
    }
}

pub(super) fn terminate(job: &OwnedHandle, exit_code: u32) -> Result<(), WindowsProcessError> {
    // SAFETY: job is a live Job Object handle owned by the child guard.
    if unsafe { TerminateJobObject(job.raw(), exit_code) } == 0 {
        Err(last_error("TerminateJobObject"))
    } else {
        Ok(())
    }
}

pub(super) fn resource_limit_violation(
    job: &OwnedHandle,
    completion_port: &OwnedHandle,
) -> Result<Option<ResourceLimitViolation>, WindowsProcessError> {
    let mut observed = None;
    let mut wait_for_delivery = false;
    loop {
        let mut message = 0_u32;
        let mut key = 0_usize;
        let mut overlapped: *mut OVERLAPPED = null_mut();
        let timeout_ms = if wait_for_delivery { 100 } else { 0 };
        // SAFETY: all output pointers are valid and the timeout is strictly bounded.
        let status = unsafe {
            GetQueuedCompletionStatus(
                completion_port.raw(),
                &mut message,
                &mut key,
                &mut overlapped,
                timeout_ms,
            )
        };
        if status == 0 {
            // SAFETY: GetLastError immediately follows the failed Win32 call.
            let error = unsafe { GetLastError() };
            if error == WAIT_TIMEOUT {
                if !wait_for_delivery {
                    wait_for_delivery = true;
                    continue;
                }
                break;
            }
            return Err(code_error("GetQueuedCompletionStatus", error));
        }
        if key != job.raw() as usize {
            return Err(WindowsProcessError::Invalid(
                "Job Object completion key did not match its job".into(),
            ));
        }
        match message {
            JOB_OBJECT_MSG_JOB_MEMORY_LIMIT | JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT => {
                observed = Some(ResourceLimitViolation::Memory);
            }
            JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT
                if observed != Some(ResourceLimitViolation::Memory) =>
            {
                observed = Some(ResourceLimitViolation::ProcessCount);
            }
            _ => {}
        }
    }
    if observed.is_some() {
        return Ok(observed);
    }
    // SAFETY: zero is the documented initial state for this query structure.
    let mut information: JOBOBJECT_LIMIT_VIOLATION_INFORMATION_2 = unsafe { zeroed() };
    // SAFETY: job is live and information is a correctly sized writable buffer.
    if unsafe {
        QueryInformationJobObject(
            job.raw(),
            JobObjectLimitViolationInformation2,
            (&raw mut information).cast(),
            u32::try_from(size_of::<JOBOBJECT_LIMIT_VIOLATION_INFORMATION_2>())
                .expect("structure size fits u32"),
            null_mut(),
        )
    } == 0
    {
        return Err(last_error("QueryInformationJobObject(limit violation)"));
    }
    if information.ViolationLimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0 {
        Ok(Some(ResourceLimitViolation::Memory))
    } else if information.ViolationLimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0 {
        Ok(Some(ResourceLimitViolation::ProcessCount))
    } else {
        Ok(None)
    }
}

fn pipe(operation: &'static str) -> Result<(OwnedHandle, OwnedHandle), WindowsProcessError> {
    let mut read = null_mut();
    let mut write = null_mut();
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).expect("structure size fits u32"),
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: output pointers and the security-attributes pointer are valid for this call.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(last_error(operation));
    }
    Ok((
        OwnedHandle::new(read, operation)?,
        OwnedHandle::new(write, operation)?,
    ))
}

fn cmd_command_index(executable: &OsStr, arguments: &[String]) -> Option<usize> {
    std::path::Path::new(executable)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"))
        .then(|| {
            arguments.iter().position(|argument| {
                argument.eq_ignore_ascii_case("/c") || argument.eq_ignore_ascii_case("/k")
            })
        })
        .flatten()
        .filter(|index| index + 2 == arguments.len())
}

/// Keep the command source following cmd.exe /C or /K intact across CreateProcessW.
pub fn configure_command_arguments(command: &mut std::process::Command, arguments: &[String]) {
    use std::os::windows::process::CommandExt as _;

    if let Some(index) = cmd_command_index(command.get_program(), arguments) {
        command
            .args(&arguments[..=index])
            .raw_arg(format!("\"{}\"", arguments[index + 1]));
    } else {
        command.args(arguments);
    }
}

pub(super) fn windows_command_line(executable: &OsStr, arguments: &[String]) -> String {
    if let Some(index) = cmd_command_index(executable, arguments) {
        let prefix = std::iter::once(executable.to_string_lossy().into_owned())
            .chain(arguments[..=index].iter().cloned())
            .map(|argument| quote_argument(&argument))
            .collect::<Vec<_>>()
            .join(" ");
        return format!("{prefix} \"{}\"", arguments[index + 1]);
    }
    std::iter::once(executable.to_string_lossy().into_owned())
        .chain(arguments.iter().cloned())
        .map(|argument| quote_argument(&argument))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_argument(argument: &str) -> String {
    if !argument.is_empty()
        && !argument
            .bytes()
            .any(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\r' | b'"'))
    {
        return argument.into();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0_usize;
    for character in argument.chars() {
        if character == '\\' {
            backslashes += 1;
        } else if character == '"' {
            quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
            quoted.push('"');
            backslashes = 0;
        } else {
            quoted.extend(std::iter::repeat_n('\\', backslashes));
            quoted.push(character);
            backslashes = 0;
        }
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

/// Use a legacy Win32 path only if every component keeps its filesystem meaning.
pub fn compatible_process_path(path: &std::path::Path) -> &std::path::Path {
    let candidate = dunce::simplified(path);
    // A reserved name can have multiple extensions or a superscript port number.
    if candidate.as_os_str() != path.as_os_str()
        && candidate
            .iter()
            .any(colossus_windows_native::is_dos_device_name)
    {
        return path;
    }
    candidate
}

pub(super) fn wide_process_path(value: &std::path::Path) -> Vec<u16> {
    wide(crate::compatible_process_path(value).as_os_str())
}

pub(super) fn environment_block(
    environment: &std::collections::BTreeMap<String, String>,
) -> Vec<u16> {
    let mut entries = environment.iter().collect::<Vec<_>>();
    entries.sort_by(|left, right| {
        left.0
            .to_ascii_lowercase()
            .cmp(&right.0.to_ascii_lowercase())
    });
    let mut block = Vec::new();
    for (name, value) in entries {
        let value = crate::compatible_process_path(std::path::Path::new(value)).display();
        block.extend(format!("{name}={value}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn last_error(operation: &'static str) -> WindowsProcessError {
    WindowsProcessError::Win32 {
        operation,
        source: std::io::Error::last_os_error(),
    }
}

fn code_error(operation: &'static str, code: u32) -> WindowsProcessError {
    WindowsProcessError::Win32 {
        operation,
        source: std::io::Error::from_raw_os_error(i32::from_ne_bytes(code.to_ne_bytes())),
    }
}
