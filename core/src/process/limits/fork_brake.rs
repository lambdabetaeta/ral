//! macOS `RLIMIT_NPROC` counts all processes of the user's real UID, so the
//! limit leaves the user an eighth of what they may have, and each nested
//! launch keeps a further reserve.

use rustix::process::Rlimit;
#[cfg(target_os = "macos")]
use {
    crate::fact::{BudgetFailure, OsFailure},
    std::io,
};

/// Seven eighths of the least of the ceiling and the inherited limits, so
/// never above either limit. `None` is unlimited.
fn seven_eighths(ceiling: u64, inherited: Rlimit) -> u64 {
    let least = [inherited.current, inherited.maximum]
        .into_iter()
        .flatten()
        .fold(ceiling, u64::min);
    least - least / 8
}

/// The child's `RLIMIT_NPROC`, soft and hard.
#[cfg(target_os = "macos")]
pub(super) fn limit() -> Result<u64, BudgetFailure> {
    let (ceiling, inherited) = bounds()?;
    Ok(seven_eighths(ceiling, inherited))
}

/// The limit and what it was drawn from, read again: a launch keeps nothing.
#[cfg(target_os = "macos")]
pub(super) fn hint() -> Option<String> {
    let (ceiling, inherited) = bounds().ok()?;
    let show = |n: Option<u64>| n.map_or_else(|| "unlimited".into(), |n| n.to_string());
    Some(format!(
        "this command ran with a process limit of {}: seven eighths of the least of \
         kern.maxprocperuid ({ceiling}), the soft limit ({}) and the hard limit ({}). Exit \
         status 128 can accompany a refused fork, but does not prove one. If the command \
         reported that it could not fork, reduce concurrent processes and retry; widening fs \
         or exec grants does not raise this limit.",
        seven_eighths(ceiling, inherited),
        show(inherited.current),
        show(inherited.maximum),
    ))
}

/// `kern.maxprocperuid` and this process's own `RLIMIT_NPROC`.
#[cfg(target_os = "macos")]
fn bounds() -> Result<(u64, Rlimit), BudgetFailure> {
    let mut ceiling: libc::c_int = 0;
    let mut len = size_of_val(&ceiling);
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.maxprocperuid".as_ptr(),
            (&raw mut ceiling).cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        let cause = OsFailure::from(&io::Error::last_os_error());
        return Err(BudgetFailure::ReadCeiling(cause));
    }
    let ceiling = u64::try_from(ceiling).map_err(|_| BudgetFailure::InvalidCeiling(ceiling))?;
    let inherited = rustix::process::getrlimit(rustix::process::Resource::Nproc);
    Ok((ceiling, inherited))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_seven_eighths_of_the_least_bound() {
        let limit = |ceiling, current, maximum| seven_eighths(ceiling, Rlimit { current, maximum });
        for (ceiling, expected) in [(2666, 2333), (8, 7), (7, 7), (0, 0)] {
            assert_eq!(limit(ceiling, None, None), expected, "ceiling {ceiling}");
        }
        assert_eq!(limit(2666, Some(800), Some(1600)), 700);
        assert_eq!(limit(2666, None, Some(1600)), 1400);
        assert_eq!(limit(800, Some(1600), Some(3200)), 700);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_limited_child_holds_the_limit_as_soft_and_hard() {
        use crate::process::{Launch, Placement, StdioSpec};
        use std::io::Read;
        let mut cmd = Launch::new("sh");
        cmd.args(["-c", "ulimit -Su; ulimit -Hu"]);
        cmd.stdout(StdioSpec::Piped);
        cmd.limit_resources().unwrap();
        let mut child = cmd
            .spawn(
                Placement::inherit(),
                &crate::process::SessionScope::default().child(),
            )
            .unwrap()
            .child;
        let mut out = String::new();
        child
            .take_stdout()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        child.reap().unwrap();
        let limits: Vec<u64> = out.lines().map(|l| l.parse().unwrap()).collect();
        let (ceiling, inherited) = bounds().unwrap();
        let user = inherited.current.map_or(ceiling, |soft| soft.min(ceiling));
        assert_eq!(limits, [limit().unwrap(); 2]);
        assert!(limits[0] < user, "not below the user's {user}: {limits:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_exhausted_child_cannot_fork_but_the_parent_still_can() {
        use crate::process::Launch;
        let run = |limit| {
            let mut cmd = Launch::new("/bin/sh");
            cmd.args(["-c", "/usr/bin/true; exit $?"]);
            cmd.setup.grant_limits = Some(crate::process::limits::GrantLimits { forks: limit });
            cmd.output().unwrap()
        };
        let allowed = run(limit().unwrap());
        assert!(allowed.status.success(), "{allowed:?}");
        let denied = run(0);
        assert!(!denied.status.success(), "{denied:?}");
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains("fork"),
            "{denied:?}"
        );
        let after = run(limit().unwrap());
        assert!(after.status.success(), "the parent was capped: {after:?}");
    }
}
