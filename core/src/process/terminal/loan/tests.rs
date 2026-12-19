use super::*;
use crate::process::{SessionScope, TerminalAccess, TerminalLease};
use crate::test_helper::subprocess;

#[cfg(unix)]
#[path = "tests/unix.rs"]
mod unix;

fn capture_terminal(home: &ScopeNode) -> TerminalSnapshot {
    let lease = TerminalLease::mint_at_startup(true).unwrap();
    let permit = TerminalAccess::ExplicitLoan
        .reach(Some(&lease), home, false)
        .unwrap();
    TerminalSnapshot::capture(permit)
}

fn interrupt() -> Signal {
    #[cfg(unix)]
    {
        Signal::new(libc::SIGINT)
    }
    #[cfg(windows)]
    {
        Signal::new(windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT)
    }
}

#[test]
fn reclaim_reports_the_final_terminal_signal() {
    subprocess::isolated(
        "process::terminal::loan::tests::reclaim_reports_the_final_terminal_signal",
        || {
            for last in [None, Some(interrupt())] {
                let home = SessionScope::default().child();
                let terminal = capture_terminal(&home).assumed();
                assert!(matches!(terminal.0, RestoreTerminal::Foreground { .. }));
                assert_eq!(terminal.reported_cause(), None);
                assert_eq!(home.cause(), None);
                terminal.reclaim(last);
                #[cfg(unix)]
                assert_eq!(home.cause(), last.map(|_| CancelCause::Interrupted));
                // The console delivers Ctrl-C to ral directly.
                #[cfg(windows)]
                assert_eq!(home.cause(), None);
            }
        },
    );
}
