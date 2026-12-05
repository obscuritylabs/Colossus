use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};
use std::{collections::BTreeMap, io};

// No filesystem/socket creation, descriptor duplication, fork, exec, ptrace or signals.
// Restrict inherited descriptors too. Mappings must be anonymous and non-executable.
pub(super) fn restrict() -> io::Result<()> {
    use libc::*;
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = [
        SYS_exit,
        SYS_exit_group,
        SYS_brk,
        SYS_munmap,
        SYS_mremap,
        SYS_madvise,
        SYS_rt_sigreturn,
        SYS_sigaltstack,
        SYS_futex,
        SYS_clock_gettime,
        SYS_close,
    ]
    .into_iter()
    .map(|nr| (nr, Vec::new()))
    .collect();
    let rule = |conditions| SeccompRule::new(conditions).map_err(io::Error::other);
    let eq = |arg, value| {
        SeccompCondition::new(arg, SeccompCmpArgLen::Dword, SeccompCmpOp::Eq, value)
            .map_err(io::Error::other)
    };
    let mask = |arg, mask, value| {
        SeccompCondition::new(
            arg,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::MaskedEq(mask),
            value,
        )
        .map_err(io::Error::other)
    };
    rules.insert(SYS_read, vec![rule(vec![eq(0, 0)?])?]);
    rules.insert(
        SYS_write,
        vec![rule(vec![eq(0, 1)?])?, rule(vec![eq(0, 2)?])?],
    );
    rules.insert(
        SYS_mmap,
        vec![rule(vec![
            mask(2, PROT_EXEC as u64, 0)?,
            mask(3, MAP_ANONYMOUS as u64, MAP_ANONYMOUS as u64)?,
        ])?],
    );
    rules.insert(
        SYS_mprotect,
        vec![rule(vec![mask(2, PROT_EXEC as u64, 0)?])?],
    );
    let arch = std::env::consts::ARCH
        .try_into()
        .map_err(io::Error::other)?;
    let filter: BpfProgram = SeccompFilter::new(
        rules,
        SeccompAction::Errno(EPERM as u32),
        SeccompAction::Allow,
        arch,
    )
    .map_err(io::Error::other)?
    .try_into()
    .map_err(io::Error::other)?;
    let parent = rustix::process::getppid();
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))?;
    if rustix::process::getppid() != parent {
        return Err(io::Error::other("worker lost its parent during startup"));
    }
    super::worker::tighten_limit(rustix::process::Resource::As, 512 * 1024 * 1024)?;
    seccompiler::apply_filter_all_threads(&filter).map_err(io::Error::other)
}
