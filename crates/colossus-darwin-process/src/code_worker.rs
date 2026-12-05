//! Fixed deny-by-default compute worker policy and live-image equality.
use std::{
    ffi::{c_char, c_int, c_void},
    io,
    mem::MaybeUninit,
    ptr,
};

#[link(name = "sandbox")]
unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

unsafe extern "C" {
    fn csops(pid: libc::pid_t, operation: u32, address: *mut c_void, size: usize) -> c_int;
}

fn cdhash(pid: libc::pid_t) -> io::Result<[u8; 20]> {
    const CS_OPS_CDHASH: u32 = 5;
    let mut hash = [0_u8; 20];
    // SAFETY: csops writes at most the length of this live array and retains no pointer.
    if unsafe { csops(pid, CS_OPS_CDHASH, hash.as_mut_ptr().cast(), hash.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if hash == [0; 20] {
        return Err(io::Error::other("worker code directory hash unavailable"));
    }
    Ok(hash)
}

/// Verify that the suspended child holds the same signed Mach-O slice as its
/// running parent. The caller retains the unreaped child throughout the check.
pub fn verify_code_worker_image(child: &crate::DarwinChild) -> io::Result<()> {
    if cdhash(0)? != cdhash(child.pid() as libc::pid_t)? {
        return Err(io::Error::other(
            "suspended worker image differs from its parent",
        ));
    }
    Ok(())
}

// Darwin counts preloaded Mach-O and dyld shared mappings in RLIMIT_AS. Allow
// this amount of growth from the running worker's baseline, subject to the
// tighter inherited soft limit. This bounds address space growth, not RSS.
fn bound_address_space() -> io::Result<()> {
    const GROWTH: usize = 512 * 1024 * 1024;
    let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as c_int;
    // SAFETY: the buffer has exactly the size and alignment for PROC_PIDTASKINFO.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return Err(io::Error::other("worker virtual size unavailable"));
    }
    // SAFETY: proc_pidinfo wrote the entire returned proc_taskinfo.
    let baseline = unsafe { info.assume_init() }.pti_virtual_size;
    let mut inherited = MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: getrlimit may initialize the complete structure and retains no pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, inherited.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: getrlimit returned success.
    let limit = unsafe { inherited.assume_init() }
        .rlim_cur
        .min(baseline.saturating_add(GROWTH as u64));
    let bound = libc::rlimit {
        rlim_cur: limit,
        rlim_max: limit,
    };
    // SAFETY: setrlimit reads the supplied structure for the duration of the call.
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &bound) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Reject kernels that accept a limit without actually enforcing it. This
    // probe reserves virtual addresses only; no mapped bytes are accessed.
    let length = GROWTH + 1;
    // SAFETY: anonymous mapping with a kernel-selected address and no access.
    let mapping = unsafe {
        libc::mmap(
            ptr::null_mut(),
            length,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if mapping == libc::MAP_FAILED
        && io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM)
    {
        return Ok(());
    }
    if mapping != libc::MAP_FAILED {
        // SAFETY: this exact unaccessed mapping was created above.
        unsafe { libc::munmap(mapping, length) };
    }
    Err(io::Error::other(
        "worker address-space limit was not verified",
    ))
}

/// Permanently restrict this already-loaded single-thread worker. The empty
/// allowlist grants no file opens, sockets, Mach services, process creation or exec.
pub fn restrict_code_worker() -> io::Result<()> {
    bound_address_space()?;
    let mut error = ptr::null_mut();
    // SAFETY: fixed NUL-terminated profile and valid output pointer. The caller
    // invokes this before accepting source. No extension token is issued.
    let result = unsafe { sandbox_init(c"(version 1)(deny default)".as_ptr(), 0, &mut error) };
    if !error.is_null() {
        // SAFETY: the preceding call initialized this error allocation.
        unsafe { sandbox_free_error(error) };
    }
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::other("worker sandbox installation failed"))
    }
}
