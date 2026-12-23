use super::*;
use crate::process::{SessionScope, TerminalAccess, TerminalLease};
use crate::test_helper::subprocess;

#[cfg(unix)]
#[path = "tests/unix.rs"]
mod unix;

fn capture_terminal(terminal: std::fs::File, home: &ScopeNode) -> TerminalSnapshot {
    let lease = TerminalLease::over(terminal);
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
                let stand_in = tempfile::tempfile().expect("a stand-in");
                let terminal = capture_terminal(stand_in, &home).assumed();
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
