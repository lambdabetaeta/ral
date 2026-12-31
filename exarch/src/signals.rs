//! The process's signals: [`hear`] takes them over, and [`face`] forwards them to every live
//! root of the fleet as that agent's Stop, or as the exarchate's end.

use crate::exarchate::Exarchate;
use ral_core::process::{Ambient, AmbientForward, IfIgnored, RootCause, ScopeNode, hear_signals};
use std::io;
use std::sync::Arc;

/// Why a command that cannot hear the process's signals ends.
pub(crate) fn unheard(why: impl std::fmt::Display) -> String {
    format!("could not listen for this process's signals: {why}")
}

/// Forward this process's signals to every live root of `exarchate` for as long as
/// the guard lives: an interrupt stops each root, a shutdown ends the exarchate.
pub(crate) fn face(exarchate: &Arc<Exarchate>) -> io::Result<AmbientForward> {
    let exarchate = Arc::clone(exarchate);
    ral_core::process::forward_ambient(move |ambient| match ambient {
        Ambient::Interrupt => {
            for root in exarchate.roots() {
                let _ = root.stop_current();
            }
        }
        Ambient::Root(cause) => exarchate.end(cause),
    })
}

/// Take over the process's signals. SIGQUIT, SIGTERM and SIGHUP end exarch, the third of them at
/// once; Ctrl-C stops what is at work. The scope lasts until the next of them.
pub(crate) fn hear() -> io::Result<ScopeNode> {
    let ending = [RootCause::Aborted, RootCause::Terminated].map(Ambient::Root);
    hear_signals(&ending, IfIgnored::Leave)
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::agent::testkit::{take_job, test_agent};
    use ral_core::test_helper::eventually;
    use std::time::Duration;

    /// A delivered SIGINT reaches the faced trunk as an interrupt, and a SIGTERM as its end.
    #[test]
    #[ignore = "delivers a real process-wide SIGINT and SIGTERM: driven in its own process by signal_delivery_tests_own_their_process"]
    fn a_delivered_signal_reaches_the_faced_trunk_without_escalating() {
        crate::boot::face_process_signals(&ral_core::io::terminal::TerminalState::default())
            .expect("face signals");
        let fleet = crate::agent::fleet::Fleet::for_test();
        let mut trunk = test_agent(&fleet, "trunk", None).expect("a fresh trunk");
        trunk.say("open an exchange").unwrap();
        let (_, exchange) =
            take_job(&mut trunk.mailbox).expect("the queued prompt must mint an exchange");
        trunk.say("queued human text").unwrap();
        let _signals = face(&fleet.exarchate).expect("face");

        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0, "raise SIGINT");
        assert!(
            // A forwarded signal lands on the forwarder's own thread.
            eventually(Duration::from_secs(10), || exchange
                .is_cancelled()
                .then_some(()))
            .is_some(),
            "a delivered SIGINT must reach the faced trunk"
        );
        assert!(
            trunk.is_live(),
            "a SIGINT interrupts the trunk, never ends it"
        );
        assert_eq!(trunk.queued(), ["queued human text"]);

        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0, "raise SIGTERM");
        assert!(
            eventually(Duration::from_secs(10), || (!trunk.is_live()).then_some(())).is_some(),
            "a delivered SIGTERM must end the faced trunk"
        );
    }

    /// Drive the `#[ignore]`d test above in a child process of its own.
    /// Delivered signals are process-wide, so in the parallel test binary they
    /// would reach whatever *other* test is mid-exchange.
    #[test]
    fn signal_delivery_tests_own_their_process() {
        let exe = std::env::current_exe().expect("test binary path");
        let name = "signals::tests::a_delivered_signal_reaches_the_faced_trunk_without_escalating";
        let mut child = std::process::Command::new(&exe);
        child.args(["--exact", name, "--ignored"]);
        ral_core::test_helper::heeding_signals(&mut child);
        let out = child.output().expect("spawn the child test process");
        let stdout = String::from_utf8_lossy(&out.stdout);
        // Without the pass count, a renamed test would make the child
        // silently run nothing and still exit 0.
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "child signal test {name} failed or did not run:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
