use colossus_darwin_process::{SpawnedPipes, spawn_suspended_pipes, verify_code_worker_image};
use std::{ffi::OsString, io};

pub(super) fn launch(arg: &str) -> io::Result<SpawnedPipes> {
    let executable = std::env::current_exe()?;
    let mut child = spawn_suspended_pipes(&executable, &[OsString::from(arg)], &[])?;
    verify_code_worker_image(&child.child)?;
    child.child.resume()?;
    Ok(child)
}
