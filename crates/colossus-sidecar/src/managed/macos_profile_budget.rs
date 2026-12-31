//! Process-local descriptor allowance for the native browser profile guard.
use rustix::process::{Resource, Rlimit};

// The macOS native-profile snapshot retains one descriptor per ordinary file
// and directory up to its 8,192-entry bound. Leave room for bootstrap, IPC,
// directory iteration, and the runtime's other concurrently owned handles.
const NATIVE_PROFILE_CENSUS_ENTRY_BOUND: u64 = 8_192;
const PROCESS_DESCRIPTOR_HEADROOM: u64 = 1_024;
const REQUIRED_NOFILE_SOFT_LIMIT: u64 =
    NATIVE_PROFILE_CENSUS_ENTRY_BOUND + PROCESS_DESCRIPTOR_HEADROOM;

fn limit_to_install(current: Rlimit) -> Result<Option<Rlimit>, ()> {
    if current
        .current
        .is_none_or(|soft| soft >= REQUIRED_NOFILE_SOFT_LIMIT)
    {
        return Ok(None);
    }
    if current
        .maximum
        .is_some_and(|hard| hard < REQUIRED_NOFILE_SOFT_LIMIT)
    {
        return Err(());
    }
    Ok(Some(Rlimit {
        current: Some(REQUIRED_NOFILE_SOFT_LIMIT),
        maximum: current.maximum,
    }))
}

/// Bound the process-local descriptor budget for the retained native cache
/// census. The hard limit and all system/launchd settings remain unchanged.
pub(super) fn prepare() -> Result<(), ()> {
    let original = rustix::process::getrlimit(Resource::Nofile);
    if let Some(target) = limit_to_install(original)? {
        rustix::process::setrlimit(Resource::Nofile, target).map_err(|_| ())?;
    }
    let actual = rustix::process::getrlimit(Resource::Nofile);
    if actual.maximum != original.maximum || limit_to_install(actual)?.is_some() {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nofile_budget_never_raises_hard_and_fails_closed_when_hard_is_too_low() {
        let enough = REQUIRED_NOFILE_SOFT_LIMIT;
        assert_eq!(
            limit_to_install(Rlimit {
                current: None,
                maximum: None
            }),
            Ok(None)
        );
        assert_eq!(
            limit_to_install(Rlimit {
                current: Some(enough),
                maximum: Some(enough),
            }),
            Ok(None)
        );
        assert_eq!(
            limit_to_install(Rlimit {
                current: Some(256),
                maximum: Some(enough + 1),
            }),
            Ok(Some(Rlimit {
                current: Some(enough),
                maximum: Some(enough + 1),
            }))
        );
        assert_eq!(
            limit_to_install(Rlimit {
                current: Some(256),
                maximum: None,
            }),
            Ok(Some(Rlimit {
                current: Some(enough),
                maximum: None,
            }))
        );
        assert_eq!(
            limit_to_install(Rlimit {
                current: Some(256),
                maximum: Some(enough - 1),
            }),
            Err(())
        );
    }
}
