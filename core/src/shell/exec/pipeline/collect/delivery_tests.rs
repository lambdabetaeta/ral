//! Finite delivery at the collector's settlement boundaries.

use super::tests::told;
use super::*;
use crate::fact::{Failure, FailureCode as _, Reason};
use crate::io::{Sink, Source, child::Connection};
use crate::process::{Launch, SessionScope};
use crate::test_helper::NEVER_RETURNS;

/// `ending` with a failed delivery, in words.
fn undelivered(ending: Settled<()>) -> String {
    let read = Err(io::Error::other("test drain read"));
    told(delivered(ending, read, "tool").map(|()| Value::UNIT))
}

#[test]
fn a_failed_delivery_replaces_success_or_a_named_reader_gone_stop_alone() {
    use CancelCause::{ReaderGone, TimedOut};
    let owner = SessionScope::default().child().id();
    let program = Error::new(Reason::process("tool", Failure::Exited(3)));
    let unread = "could not read a pipe: test drain read";
    for (ending, expected) in [
        (Ok(()), unread),
        (Err(Break::stopped(ReaderGone, Some(owner))), unread),
        (Err(program.clone().into()), "tool: exited with status 3"),
        (Err(Escape::Exit(4).into()), "exit 4"),
        (Err(Break::stopped(ReaderGone, None)), "ReaderGone"),
        (Err(Break::stopped(TimedOut, None)), "TimedOut"),
    ] {
        let case = format!("{ending:?}");
        assert_eq!(undelivered(ending), expected, "{case}");
    }
    let read = Err(io::Error::other("test drain read"));
    let Err(Break::Error(error)) = delivered(Err(program.into()), read, "tool") else {
        panic!("the program's error is kept")
    };
    assert!(error.context().unwrap().contains("test drain read"));
}

#[test]
fn a_stronger_classified_stop_cannot_be_forgiven_even_if_attribution_preceded_it() {
    let home = SessionScope::default().child();
    let sent = Some(CancelCause::ReaderGone);
    let ending = || Err(Break::cancelled(CancelCause::ReaderGone, &home));
    assert!(forgives(&ending(), sent, sent));
    home.cancel(CancelCause::TimedOut);
    assert!(!forgives(&ending(), sent, sent));
}

#[test]
fn both_settlement_paths_finish_a_sent_cut_without_rewriting_the_filed_exit() {
    for lone in [false, true] {
        let mut launch = Launch::new("not started");
        let (sink, buffer) = crate::io::new_buffer();
        let (mut collect, _) = CollectState::for_step_test();
        let drains = Connection::new(&Source::Empty, &sink, &Sink::Stderr)
            .unwrap()
            .install(&mut launch)
            .start(&collect.scope)
            .unwrap();
        drop(sink);
        #[cfg(target_os = "linux")]
        let root = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let domain = Some(Session::stand_in(root.path()).stand_in_leaf());
        #[cfg(not(target_os = "linux"))]
        let domain = None;
        collect.observed.push(Some(StageEnd::External {
            end: ExternalEnd {
                domain,
                drains,
                ..ExternalEnd::bare()
            },
            outcome: WaitOutcome::Exited(3),
            sent: Some(CancelCause::ReaderGone),
            abandoned: false,
        }));
        let (publish, recorded) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut shell = crate::test_helper::core_shell();
            let settled = if lone {
                collect.settle_lone()
            } else {
                collect
                    .fold(None, &Mooring::adrift(), &mut shell)
                    .map(|_| ())
            };
            let _ = publish.send(settled);
        });
        let ending = recorded.recv_timeout(NEVER_RETURNS);
        let released = Arc::strong_count(&buffer) == 1;
        drop(launch);
        worker.join().unwrap();
        assert!(released, "lone={lone}: the drain still owned the sink");
        #[cfg(target_os = "linux")]
        assert!(!root.path().join("exec-0").exists());
        assert!(
            matches!(ending.unwrap(), Err(Break::Error(error)) if error.failure_code().get() == 3)
        );
    }
}

#[cfg(unix)]
mod held {
    use super::super::tests::window;
    use super::*;
    use crate::io::LineFn;
    use crate::process::{Placement, StdioSpec};
    use crate::test_helper::terminal::{Checkpoint, checkpoints};

    fn with_held_stdout(test: impl FnOnce(Checkpoint) + Send) {
        let (mut holder, child) = checkpoints().unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            let worker = threads.spawn(move || {
                test(child);
                let _ = done.send(());
            });
            let ready = holder.expect(b'R');
            let result = finished.recv_timeout(NEVER_RETURNS);
            drop(holder);
            worker.join().unwrap();
            ready.expect("descendant must hold stdout");
            result.expect("settlement must finish without the descendant's EOF");
        });
    }

    fn tail_drain(scope: &Scope, child: Checkpoint, line: LineFn) -> Drains {
        let sink = Sink::Watch {
            line,
            pending: Vec::new(),
        };
        let mut launch = Launch::new("/bin/sh");
        launch.args([
            "-c",
            "exec 3<&0; (printf R >&3; IFS= read -r release <&3) & printf tail",
        ]);
        let drains = Connection::new(&Source::Empty, &sink, &Sink::Stderr)
            .unwrap()
            .install(&mut launch)
            .start(scope)
            .unwrap();
        launch.stdin(StdioSpec::from_owned(std::os::fd::OwnedFd::from(child)));
        let mut child = launch.spawn(Placement::NewSession, scope).unwrap().child;
        assert!(child.reap().unwrap().success());
        drains
    }

    #[test]
    fn a_stronger_outer_cause_during_delivery_prevents_forgiving_the_cut() {
        with_held_stdout(|child| {
            let outer = SessionScope::default().child();
            let scope = outer.child();
            let striker = outer.clone();
            let drains = tail_drain(
                &scope,
                child,
                Arc::new(move |line| {
                    assert_eq!(line, b"tail");
                    striker.cancel(CancelCause::TimedOut);
                }),
            );
            let shell = crate::test_helper::core_shell();
            let end = ExternalEnd {
                drains,
                ..ExternalEnd::bare()
            };
            let observed = end.observe(
                WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL)),
                Some(CancelCause::ReaderGone),
                false,
                window(&scope),
                &shell,
            );
            assert!(matches!(
                observed.end,
                End::Stopped(Stop { cause: CancelCause::TimedOut, owner: Some(owner), .. }) if owner == outer.id()
            ));
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_hand_off_panic_reaches_the_collector_after_adoption() {
        use crate::fact::StandardStream;
        use crate::process::domain::CgroupNotice;

        with_held_stdout(|child| {
            let root = tempfile::tempdir().unwrap();
            let session = Session::stand_in(root.path());
            let domain = session.stand_in_leaf();
            let leaf = root.path().join("exec-0");
            std::fs::write(leaf.join("cgroup.events"), b"populated 1\n").unwrap();
            std::fs::write(leaf.join("cgroup.procs"), std::process::id().to_string()).unwrap();
            std::fs::write(leaf.join("pids.current"), b"1").unwrap();
            let scope = SessionScope::default().child();
            let drains = tail_drain(&scope, child, Arc::new(|_| std::panic::panic_any(37u8)));
            let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drained(Some(domain), drains, None, window(&scope))
            })) else {
                panic!("hand-off must rethrow the sink panic");
            };
            assert_eq!(payload.downcast_ref::<u8>(), Some(&37));
            assert_eq!(session.retained_cgroups().len(), 1);
            assert!(matches!(
                session.take_notices().as_slice(),
                [CgroupNotice::Adopted { held, .. }] if held.as_slice() == [StandardStream::Stdout]
            ));
        });
    }
}
