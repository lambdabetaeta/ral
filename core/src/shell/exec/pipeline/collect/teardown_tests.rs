//! A command's domain at settlement: killed, released or adopted, and
//! ral's cleanup failure folded into the stage's ending.

use super::*;
use crate::fact::{Failure, Reason};
use crate::shell::runtime::{Error, Escape};

fn program_error() -> Error {
    Error::new(Reason::process("tool", Failure::Exited(1)))
}

fn exit() -> Settled<()> {
    Err(Break::Escape(Escape::Exit(3)))
}

fn stop() -> Settled<()> {
    Err(Break::stopped(CancelCause::Interrupted, None))
}

/// `Break` has no equality; its rendering stands in.
fn shown(settled: &Settled<()>) -> String {
    format!("{settled:?}")
}

#[test]
fn a_clean_cleanup_leaves_every_ending_unchanged() {
    for ending in [Ok(()), Err(program_error().into()), exit(), stop()] {
        assert_eq!(shown(&amend(ending.clone(), Ok(()))), shown(&ending));
    }
}

/// Only a domain fails a cleanup, and only Linux has one.
#[cfg(target_os = "linux")]
mod failed {
    use super::super::super::super::record::CommandRecord;
    use super::*;
    use crate::fact::{DomainFailure, DomainFailureOs, DomainStep, LaunchFailure};
    use crate::process::domain::{News, Session};
    use crate::shell::runtime::Prov;
    use crate::source::{FileId, Span};

    /// A frame at a site of its own, so its claim is visible.
    fn frame() -> StageFrame {
        StageFrame {
            prov: Prov::Live {
                name: "stage".into(),
                span: Span::new(FileId::DUMMY, 3, 5),
            },
            record: CommandRecord::silent(),
        }
    }

    /// The error ral's failed cleanup reads as.
    fn cleanup_error() -> Error {
        crate::process::launch::refused(LaunchFailure::Domain(cleanup_failure()))
    }

    fn cleanup_failure() -> DomainFailure {
        DomainFailure::Os(DomainFailureOs {
            domain: "ral-exec/session-0/exec-0".into(),
            step: DomainStep::Kill,
            cause: (&std::io::Error::from(std::io::ErrorKind::PermissionDenied)).into(),
        })
    }

    /// A failed cleanup over a stand-in session, whose notices it may reach.
    fn failed_cleanup() -> (Cleanup, &'static Session) {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        (Err((cleanup_failure(), session, "tool".into())), session)
    }

    #[test]
    fn a_failed_cleanup_under_success_is_the_failure() {
        let (cleanup, session) = failed_cleanup();
        match amend(Ok(()), cleanup) {
            Err(Break::Error(error)) => assert_eq!(error.describe(), cleanup_error().describe()),
            other => panic!("a failed cleanup under success is an error: {other:?}"),
        }
        assert!(session.take_news().is_empty());
    }

    #[test]
    fn a_failed_cleanup_displaces_the_programs_error_keeping_it_as_context() {
        let (cleanup, session) = failed_cleanup();
        match amend(Err(program_error().into()), cleanup) {
            Err(Break::Error(error)) => {
                assert_eq!(error.describe(), cleanup_error().describe());
                assert_eq!(error.context(), Some(program_error().to_string().as_str()));
            }
            other => panic!("ral's cleanup failure outranks the program's error: {other:?}"),
        }
        assert!(session.take_news().is_empty());
    }

    /// Law 5 keeps the exit or stop; the cleanup failure reaches the notices.
    #[test]
    fn a_failed_cleanup_under_an_exit_or_a_stop_is_queued() {
        for ending in [exit(), stop()] {
            let (cleanup, session) = failed_cleanup();
            assert_eq!(shown(&amend(ending.clone(), cleanup)), shown(&ending));
            assert!(matches!(
                session.take_news().as_slice(),
                [News::Failed { command, .. }] if command == "tool"
            ));
        }
    }

    /// How `observe` ends a stage killed by `cause`, which this collector
    /// sent, once `drained` failed to kill its domain: a directory stands at
    /// the stand-in leaf's `cgroup.kill`. With the notices that reached.
    fn observed_after_sending(cause: CancelCause) -> (End, Vec<News>) {
        let shell = crate::test_helper::core_shell();
        let scope = crate::process::DurableRoot::default().child();
        let window = Window {
            started: Instant::now(),
            scope: &scope,
            owned: None,
            teardown: None,
        };
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let drain = Drain {
            domain: Some(session.stand_in_leaf()),
            drains: Drains::default(),
        };
        std::fs::create_dir(root.path().join("exec-0/cgroup.kill")).unwrap();
        let sent = Some(cause);
        let (cause, cleanup) = drained(drain, sent, window);
        let settlement = Settlement {
            name: "tool".into(),
            frame: Some(Box::new(frame())),
            denial_pids: None,
        };
        let killed = WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL));
        let end = settlement
            .observe(killed, cause, cleanup, sent, window, &shell)
            .end;
        (end, session.take_news())
    }

    /// Acceptance 7: the cut succeeded, so the failed kill is the stage's
    /// own ending, `Domain(Os{Kill})`, claimed by its frame.
    #[test]
    fn a_failed_kill_after_a_cut_this_collector_sent_is_the_stages_failure() {
        match observed_after_sending(CancelCause::ReaderGone) {
            (End::Err(error), news) => {
                assert!(
                    matches!(
                        &error.reason,
                        Reason::Launch(failure) if matches!(
                            &**failure,
                            LaunchFailure::Domain(DomainFailure::Os(DomainFailureOs {
                                step: DomainStep::Kill,
                                ..
                            }))
                        )
                    ),
                    "{error:?}"
                );
                assert_eq!(error.prov, Some(frame().prov));
                assert!(news.is_empty());
            }
            (other, _) => {
                panic!("a cut stage succeeded, so its cleanup failure is its own: {other:?}")
            }
        }
    }

    /// Acceptance 7: a stop outranks the failed kill, which reaches the
    /// session's notices.
    #[test]
    fn a_failed_kill_under_a_stop_this_collector_sent_is_queued() {
        for cause in [
            CancelCause::Interrupted,
            CancelCause::Cancelled,
            CancelCause::TimedOut,
            CancelCause::Terminated,
            CancelCause::Aborted,
        ] {
            match observed_after_sending(cause) {
                (End::Ok(_), news) => assert!(
                    matches!(
                        news.as_slice(),
                        [News::Failed {
                            failure: DomainFailure::Os(DomainFailureOs {
                                step: DomainStep::Kill,
                                ..
                            }),
                            ..
                        }]
                    ),
                    "{cause:?}"
                ),
                (other, _) => {
                    panic!("a stop outranks its cleanup failure under {cause:?}: {other:?}")
                }
            }
        }
    }
}

/// Over stand-in leaves: a cause in force kills, none releases an empty
/// domain and adopts a populated one. A regular file at `cgroup.kill` shows
/// whether the kill came.
#[cfg(target_os = "linux")]
mod disposition {
    use super::super::super::stage::{ExternalEnd, LiveExternal, StageKind};
    use super::*;
    use crate::fact::{DomainFailure, DomainFailureOs, DomainStep};
    use crate::process::domain::{News, Session};
    use std::path::{Path, PathBuf};

    fn put(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn failed_at(cleanup: Cleanup, at: DomainStep) {
        match cleanup {
            Err((DomainFailure::Os(DomainFailureOs { step, .. }), ..)) if step == at => {}
            Err((failure, ..)) => panic!("expected a failure to {at:?}: {failure:?}"),
            Ok(()) => panic!("expected a failure to {at:?}"),
        }
    }

    /// A stand-in leaf that seems to hold this process.
    fn populate(leaf: &Path) {
        put(&leaf.join("cgroup.events"), "populated 1\n");
        put(
            &leaf.join("cgroup.procs"),
            &format!("{}\n", std::process::id()),
        );
        put(&leaf.join("pids.current"), "1");
    }

    /// `drained` over the stand-in leaf `prepare` furnished, with `sent`, a
    /// scope carrying `scoped`, and the collector's `teardown`: the cause,
    /// the cleanup, and the session, beside the directory holding the leaf
    /// `exec-0` and its `cgroup.kill` file.
    fn settled(
        prepare: impl FnOnce(&Path),
        sent: Option<CancelCause>,
        scoped: Option<CancelCause>,
        teardown: Option<CancelCause>,
    ) -> (
        Option<CancelCause>,
        Cleanup,
        &'static Session,
        tempfile::TempDir,
    ) {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let drain = Drain {
            domain: Some(session.stand_in_leaf()),
            drains: Drains::default(),
        };
        let leaf = root.path().join("exec-0");
        put(&leaf.join("cgroup.kill"), "");
        prepare(&leaf);
        let scope = crate::process::DurableRoot::default().child();
        if let Some(cause) = scoped {
            scope.cancel(cause);
        }
        let window = Window {
            started: Instant::now(),
            scope: &scope,
            owned: None,
            teardown,
        };
        let (cause, cleanup) = drained(drain, sent, window);
        (cause, cleanup, session, root)
    }

    #[test]
    fn with_no_cause_an_empty_domain_is_released() {
        let (cause, cleanup, session, root) = settled(
            |leaf| std::fs::remove_file(leaf.join("cgroup.kill")).unwrap(),
            None,
            None,
            None,
        );
        assert_eq!(cause, None);
        assert!(cleanup.is_ok());
        assert!(!root.path().join("exec-0").exists());
        assert!(session.take_news().is_empty());
    }

    /// The primary ended of its own accord: its remnants are adopted, not
    /// killed, and nothing waits on them.
    #[test]
    fn with_no_cause_a_populated_domain_is_adopted_not_killed() {
        let (cause, cleanup, session, root) = settled(populate, None, None, None);
        assert_eq!(cause, None);
        assert!(cleanup.is_ok());
        assert_eq!(read(&root.path().join("exec-0/cgroup.kill")), "");
        assert!(matches!(
            session.take_news().as_slice(),
            [News::Adopted(adoption)] if adoption.command == "stand-in" && adoption.total == 1
        ));
        assert_eq!(session.remnants().len(), 1);
    }

    /// A population that cannot be read is adopted, and the observation
    /// reported: nothing waits on it, and the session's end kills it.
    #[test]
    fn with_no_cause_an_unreadable_domain_is_adopted() {
        let (cause, cleanup, session, root) = settled(
            |leaf| {
                populate(leaf);
                std::fs::remove_file(leaf.join("cgroup.events")).unwrap();
                std::fs::create_dir(leaf.join("cgroup.events")).unwrap();
            },
            None,
            None,
            None,
        );
        assert_eq!(cause, None);
        failed_at(cleanup, DomainStep::Observe);
        assert_eq!(read(&root.path().join("exec-0/cgroup.kill")), "");
        assert_eq!(session.remnants().len(), 1);
    }

    /// Each cause in force kills, filed or not, whoever began it; the cause
    /// returned is the stronger of the one sent and the scope's, a
    /// reader-gone stop this collector did not send attributing nothing.
    /// The kill's write into the stand-in then fails its removal.
    #[test]
    fn every_cause_in_force_kills_the_domain() {
        let cases = [
            // What this collector sent.
            (
                Some(CancelCause::Interrupted),
                None,
                None,
                Some(CancelCause::Interrupted),
            ),
            // The scope's.
            (
                None,
                Some(CancelCause::Cancelled),
                None,
                Some(CancelCause::Cancelled),
            ),
            (None, Some(CancelCause::ReaderGone), None, None),
            // A teardown a sibling began.
            (None, None, Some(CancelCause::Terminated), None),
        ];
        for (sent, scoped, teardown, expected) in cases {
            let (cause, cleanup, session, root) = settled(
                |leaf| put(&leaf.join("cgroup.events"), "populated 0\n"),
                sent,
                scoped,
                teardown,
            );
            assert_eq!(cause, expected, "{sent:?} {scoped:?} {teardown:?}");
            assert_eq!(read(&root.path().join("exec-0/cgroup.kill")), "1");
            failed_at(cleanup, DomainStep::Remove);
            assert!(session.take_news().is_empty());
        }
    }

    /// Stage `ix` over a killed child, its domain the stand-in leaf
    /// `exec-<ix>`: the `cgroup.kill` file to read back.
    fn staged(
        state: &mut CollectState,
        tx: &Sender<Event>,
        session: &'static Session,
        root: &Path,
        ix: usize,
    ) -> PathBuf {
        let domain = session.stand_in_leaf();
        let kill = root.join(format!("exec-{ix}/cgroup.kill"));
        put(&kill, "");
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let _ = child.kill();
        let (unheard, _) = std::sync::mpsc::channel();
        let watch = Arc::new(
            crate::process::ChildHandle::from_std(child)
                .into_watch(unheard, std::convert::identity),
        );
        state.push(StageHandle::new(
            StageKind::External(LiveExternal {
                watch,
                payload: None,
                end: ExternalEnd {
                    drain: Drain {
                        domain: Some(domain),
                        drains: Drains::default(),
                    },
                    settlement: Settlement {
                        name: format!("stage {ix}"),
                        frame: None,
                        denial_pids: None,
                    },
                },
            }),
            None,
            Slot { ix, tx: tx.clone() },
        ));
        kill
    }

    /// Acceptance 5: a reader-gone cut kills its own stage's domain alone;
    /// a teardown kills every stage's, a filed stage's included.
    #[test]
    fn a_cut_kills_only_its_own_domain_and_a_teardown_every_one() {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let (mut state, tx) = CollectState::for_step_test();
        let kills: Vec<PathBuf> = (0..3)
            .map(|ix| staged(&mut state, &tx, session, root.path(), ix))
            .collect();
        let killed = || {
            kills
                .iter()
                .map(|kill| read(kill) == "1")
                .collect::<Vec<_>>()
        };
        assert_eq!(
            step(&mut state, Event::Wrote(1)),
            Some(Effect::KillStage(1))
        );
        state.run(Effect::KillStage(1));
        assert_eq!(killed(), [false, true, false]);
        assert_eq!(
            step(&mut state, Event::Ended(0, WaitOutcome::Exited(0))),
            None
        );
        state.kill_live();
        assert_eq!(killed(), [true, true, true]);
    }

    /// Acceptance 8: a collector dropped short of observation, as by an
    /// unwind, requests the kill of every domain, a filed stage's included;
    /// the leaves wait for the session's end.
    #[test]
    fn a_dropped_collector_requests_every_domains_kill() {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let (mut state, tx) = CollectState::for_step_test();
        let kills: Vec<PathBuf> = (0..2)
            .map(|ix| staged(&mut state, &tx, session, root.path(), ix))
            .collect();
        assert_eq!(
            step(&mut state, Event::Ended(0, WaitOutcome::Exited(0))),
            None
        );
        drop(state);
        for kill in &kills {
            assert_eq!(read(kill), "1", "{}", kill.display());
            assert!(kill.parent().is_some_and(Path::is_dir));
        }
    }
}

/// Root cases, opting in through `RAL_TEST_CGROUP_ROOT`. A direct case
/// drives a jailed launch through the lone collector. An isolated helper
/// installs the session as a guest engine does, so every external its shell
/// runs is admitted to a domain of it, and reads its report on stderr.
///
/// Every helper says its pid on a control socket and waits, under a hard
/// `timeout`, for the test to close it; the test's reads are bounded. The
/// evidence is a line on the socket, its end, `cgroup.events`, or the report.
#[cfg(seccomp)]
mod guest {
    use super::*;
    use crate::process::domain::tests::{
        Delegated, control, delegated_root, emptied, ended, pid, populated, said,
    };
    use crate::process::jail::{JailLimits, Network};
    use crate::process::{DurableRoot, Launch, Ownership, StdioSpec};
    use crate::shell::run::{RunReport, RunRequest};
    use std::io::Write;
    use std::os::fd::OwnedFd;

    /// A daemon: it says its parent's pid, `timeout`'s, on fd 3, the control
    /// socket, then does `then` under that hard timeout.
    fn daemon(then: &str) -> String {
        format!("timeout 60 sh -c 'echo $PPID >&3; {then}'")
    }

    /// Wait for the test to close the control socket.
    const AWAIT_CLOSE: &str = "exec cat <&3 >/dev/null";

    fn session() -> &'static crate::process::domain::Session {
        crate::process::domain::session().expect("the helper installed its session")
    }

    /// A shell whose runs inherit `stdin` as their fd 0.
    fn reading(stdin: OwnedFd) -> Shell {
        let runtime = crate::HostSurface::default().install(crate::Runtime::bare_on(
            crate::authority::policy::Baseline::of_host().expect("the host's baseline"),
            crate::io::terminal::TerminalState::default(),
            crate::io::Source::Reader(crate::io::SourceReader::file(std::fs::File::from(stdin))),
        ));
        Shell::root(runtime.into(), crate::test_helper::process_cwd())
    }

    /// `src` run captured under `scope`, on the shell's stdin, within
    /// `wall`: its ending, stdout and stderr.
    fn ran(
        shell: &mut Shell,
        scope: &Scope,
        src: &str,
        wall: Option<Duration>,
    ) -> (End, String, String) {
        let run = crate::protocol::Run {
            stdin: crate::io::RunStdin::Inherit,
            wall,
            ..crate::protocol::Run::captured(src, crate::source::SourceOrigin::named("<test>"))
        };
        let RunReport::Ran {
            ending,
            captured: Some(captured),
            ..
        } = shell.run_under(scope, RunRequest::from(run))
        else {
            panic!("{src}: the run must be evaluated, captured");
        };
        let text = |stream: crate::io::Retained| String::from_utf8(stream.bytes).expect("text");
        (ending, text(captured.stdout), text(captured.stderr))
    }

    /// The installed session, a shell reading the helper's end of the
    /// control socket, and the test's end.
    fn guest(test: &str) -> (Delegated, Shell, std::os::unix::net::UnixStream) {
        let tree = Delegated::open(test).expect("the outer test opted in");
        tree.install();
        let (ours, theirs) = control();
        (tree, reading(theirs), ours)
    }

    /// Acceptance 1 and 3: a command that `leaves` a daemon holding none of
    /// its streams returns at once with exactly its own output. The daemon,
    /// alive, is adopted, named in the report with no stream held, listed
    /// among the remnants, and killed at the session's end with every leaf.
    fn adopts_a_daemon(test: &str, leaves: &str) {
        let (tree, mut shell, mut ours) = guest(test);
        let scope = shell.run_cancel_handle();
        let src = format!("/bin/sh -c #'exec 3<&0; {leaves}; printf own'#");
        let (end, stdout, stderr) = ran(&mut shell, &scope, &src, None);
        assert!(matches!(end, End::Ok(_)), "{end:?}");
        assert_eq!(stdout, "own");
        let remnant = pid(&mut ours);
        assert!(
            stderr.contains(&format!("({remnant})")) && stderr.contains("The session adopted"),
            "{stderr}"
        );
        assert!(!stderr.contains("still held"), "{stderr}");
        assert!(populated(&tree.leaf(0)), "the daemon outlives its command");
        let rows = session().remnants();
        assert!(
            matches!(&rows[..], [row] if row.command.contains("printf own") && !row.unkilled),
            "{rows:?}"
        );
        drop(shell);
        tree.end();
        ended(&mut ours);
    }

    #[test]
    fn a_double_forked_daemon_is_adopted_and_ends_with_the_session() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(
            a_double_forked_daemon_is_adopted_and_ends_with_the_session,
            || adopts_a_daemon(
                "double-fork",
                &format!("({} >/dev/null 2>&1 &)", daemon(AWAIT_CLOSE)),
            )
        );
    }

    /// A tmux-like daemon: fork, `setsid`, standard streams closed.
    #[test]
    fn a_setsid_daemon_is_adopted_with_its_drains_at_eof() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(a_setsid_daemon_is_adopted_with_its_drains_at_eof, || {
            adopts_a_daemon(
                "setsid",
                &format!(
                    "setsid -f {} </dev/null >/dev/null 2>&1",
                    daemon(AWAIT_CLOSE)
                ),
            );
        });
    }

    /// Acceptance 4: the capture is exactly what the command wrote before
    /// it exited, and it returns at once although its daemon holds stdout.
    /// The remnant's later write is discarded without `EPIPE`, and it lives.
    #[test]
    fn a_daemon_holding_stdout_neither_holds_its_command_nor_dies_writing() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(
            a_daemon_holding_stdout_neither_holds_its_command_nor_dies_writing,
            || {
                let (tree, mut shell, mut ours) = guest("holding");
                let scope = shell.run_cancel_handle();
                let holds = daemon("read -r go <&3; printf later; echo wrote >&3; exec cat <&3");
                let src = format!(
                    "/bin/sh -c #'exec 3<&0; printf before; setsid -f {holds} </dev/null 2>/dev/null'#"
                );
                let (end, stdout, stderr) = ran(&mut shell, &scope, &src, None);
                assert!(matches!(end, End::Ok(_)), "{end:?}");
                assert_eq!(stdout, "before");
                let remnant = pid(&mut ours);
                assert!(
                    stderr.contains(&format!("({remnant})"))
                        && stderr.contains("which still held its stdout;"),
                    "{stderr}"
                );
                ours.write_all(b"go\n").expect("cue the remnant");
                assert_eq!(
                    said(&mut ours),
                    "wrote",
                    "its write after adoption must not kill it"
                );
                assert!(populated(&tree.leaf(0)));
                drop(shell);
                tree.end();
                ended(&mut ours);
            }
        );
    }

    /// Acceptance 5: an upstream stage's daemon is adopted when the pipeline
    /// folds; the downstream's empty domain is released.
    #[test]
    fn an_upstream_remnant_is_adopted_at_the_fold() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(an_upstream_remnant_is_adopted_at_the_fold, || {
            let (tree, mut shell, mut ours) = guest("upstream");
            let scope = shell.run_cancel_handle();
            let upstream = format!(
                "exec 3<&0; setsid -f {} </dev/null >/dev/null 2>&1; echo upstream",
                daemon(AWAIT_CLOSE)
            );
            let src = format!("/bin/sh -c #'{upstream}'# | /bin/cat");
            let (end, stdout, stderr) = ran(&mut shell, &scope, &src, None);
            assert!(matches!(end, End::Ok(_)), "{end:?}");
            assert_eq!(stdout, "upstream\n");
            let remnant = pid(&mut ours);
            assert_eq!(stderr.matches(" left ").count(), 1, "{stderr}");
            assert!(
                stderr.contains(&format!("({remnant})")) && stderr.contains("echo upstream"),
                "{stderr}"
            );
            assert_eq!(
                tree.leaves().len(),
                1,
                "the downstream's domain is released"
            );
            let rows = session().remnants();
            assert!(
                matches!(&rows[..], [row] if row.command.contains("echo upstream")),
                "{rows:?}"
            );
            drop(shell);
            tree.end();
            ended(&mut ours);
        });
    }

    /// Acceptance 5: cancelled instead, the pipeline kills its upstream
    /// stage's domain, remnant and all, and reports nothing.
    #[test]
    fn an_upstream_remnant_dies_when_its_pipeline_is_cancelled_instead() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(
            an_upstream_remnant_dies_when_its_pipeline_is_cancelled_instead,
            || {
                let (tree, mut shell, mut ours) = guest("cancelled");
                let scope = shell.run_cancel_handle();
                let canceller = {
                    let scope = scope.clone();
                    std::thread::spawn(move || {
                        pid(&mut ours);
                        scope.cancel(CancelCause::Cancelled);
                        ours
                    })
                };
                let upstream = format!(
                    "exec 3<&0; setsid -f {} </dev/null >/dev/null 2>&1",
                    daemon(AWAIT_CLOSE)
                );
                let src = format!(
                    "/bin/sh -c #'{upstream}'# | /usr/bin/timeout 60 /usr/bin/tail -f /dev/null"
                );
                let (end, _, stderr) = ran(&mut shell, &scope, &src, None);
                let mut ours = canceller.join().expect("the canceller");
                assert!(
                    matches!(
                        end,
                        End::Stopped(Stop {
                            cause: CancelCause::Cancelled,
                            ..
                        })
                    ),
                    "{end:?}"
                );
                assert!(!stderr.contains(" left "), "{stderr}");
                assert!(tree.leaves().is_empty(), "every stage's domain is finished");
                assert_eq!(
                    session().remnants(),
                    [] as [crate::protocol::probe::RemnantRow; 0]
                );
                drop(shell);
                ended(&mut ours);
                tree.end();
            }
        );
    }

    /// Acceptance 5: a reader-gone cut kills its own stage's domain, daemon
    /// included; the downstream's remnant is adopted and lives.
    #[test]
    fn a_reader_gone_cut_kills_only_its_own_domain() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(a_reader_gone_cut_kills_only_its_own_domain, || {
            let (tree, mut shell, mut ours) = guest("cut");
            let scope = shell.run_cancel_handle();
            let upstream = format!(
                "exec 3<&0; setsid -f {} </dev/null >/dev/null 2>&1; exec timeout 60 yes",
                daemon(AWAIT_CLOSE)
            );
            let downstream = "setsid -f timeout 60 tail -f /dev/null </dev/null >/dev/null 2>&1; \
                              head -c 1 >/dev/null; echo downstream";
            let src = format!("/bin/sh -c #'{upstream}'# | /bin/sh -c #'{downstream}'#");
            let (end, stdout, stderr) = ran(&mut shell, &scope, &src, None);
            assert!(matches!(end, End::Ok(_)), "the cut is forgiven: {end:?}");
            assert_eq!(stdout, "downstream\n");
            assert_eq!(stderr.matches(" left ").count(), 1, "{stderr}");
            assert!(stderr.contains("echo downstream"), "{stderr}");
            drop(shell);
            // Every holder of the socket was upstream: its domain is dead.
            ended(&mut ours);
            let rows = session().remnants();
            assert!(
                matches!(&rows[..], [row] if row.command.contains("echo downstream") && row.tasks > 0),
                "{rows:?}"
            );
            tree.end();
        });
    }

    /// Acceptance 6: a wall over a lone double-forker stops it `timed out`,
    /// reports nothing, and leaves its domain observed empty and removed.
    #[test]
    fn a_wall_over_a_double_forker_times_out_without_a_report() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(
            a_wall_over_a_double_forker_times_out_without_a_report,
            || {
                let (tree, mut shell, mut ours) = guest("wall");
                let scope = shell.run_cancel_handle();
                let forker = format!(
                    "exec 3<&0; ({} >/dev/null 2>&1 &); exec timeout 60 cat >/dev/null",
                    daemon(AWAIT_CLOSE)
                );
                let src = format!("/bin/sh -c #'{forker}'#");
                let (end, _, stderr) = ran(&mut shell, &scope, &src, Some(Duration::from_secs(2)));
                assert!(
                    matches!(
                        end,
                        End::Stopped(Stop {
                            cause: CancelCause::TimedOut,
                            ..
                        })
                    ),
                    "{end:?}"
                );
                assert!(
                    !stderr.contains(" left ") && !stderr.contains("cleanup after"),
                    "{stderr}"
                );
                pid(&mut ours);
                assert_eq!(tree.leaves(), [] as [std::path::PathBuf; 0]);
                assert!(emptied(&tree.session()));
                drop(shell);
                ended(&mut ours);
                tree.end();
            }
        );
    }

    /// `launch`, born a group leader under `scope`, as the command the lone
    /// collector settles.
    fn born(launch: Launch, scope: &Scope) -> Started {
        let Spawned {
            child,
            terminal,
            domain,
            ..
        } = launch
            .spawn_leader(scope)
            .unwrap_or_else(|why| panic!("spawn: {why:?}"));
        Started {
            shown: "test".into(),
            spawned: Spawned {
                child,
                group: Group::Owns,
                terminal,
                domain,
            },
            denial_pids: None,
            drains: Drains::default(),
        }
    }

    fn shell_under(scope: &Scope) -> Shell {
        let mut shell = crate::test_helper::core_shell();
        shell.scope = Scope::clone(scope);
        shell
    }

    /// `script` under the hard `timeout`, its stdin the helper's end of a
    /// control socket, admitted by `jail` as a kept command.
    fn jailed(jail: crate::process::jail::GuestJail, script: &str, stdin: OwnedFd) -> Launch {
        let mut launch = Launch::new("/usr/bin/timeout");
        launch
            .args(["60", "/bin/sh", "-c", script])
            .stdin(StdioSpec::from_owned(stdin))
            .stdout(StdioSpec::Null)
            .stderr(StdioSpec::Null);
        launch
            .apply_guest_jail(
                jail,
                Ownership::Kept,
                Network::Shared,
                crate::authority::sandbox::Filter::envelope_programs()
                    .expect("the deny-set compiles"),
                "test".into(),
            )
            .unwrap_or_else(|why| panic!("jail: {why:?}"));
        launch
    }

    /// Acceptance 2: a fork loop under a small `pids.max`, cancelled. The
    /// finish kills it until `populated 0` within the grace, then removes
    /// its leaf.
    #[test]
    fn a_cancelled_fork_loop_is_killed_until_its_domain_is_empty() {
        let Some(tree) = Delegated::open("fork-loop") else {
            return;
        };
        let jail = tree.jail(JailLimits {
            pids_max: 32,
            ..JailLimits::default()
        });
        let (mut ours, theirs) = control();
        let script = "exec 3<&0; (f() { while :; do (f) & done; }; f) </dev/null >/dev/null 2>&1 & \
                      echo $$ >&3; read -r never <&3";
        let scope = DurableRoot::default().child();
        let started = born(jailed(jail, script, theirs), &scope);
        pid(&mut ours);
        scope.cancel(CancelCause::Cancelled);
        let ending = started.collect(Instant::now(), &shell_under(&scope));
        assert!(
            matches!(
                &ending,
                Err(Break::Escape(Escape::Stopped(Stop {
                    cause: CancelCause::Cancelled,
                    ..
                })))
            ),
            "{ending:?}"
        );
        assert!(
            jail.session.take_news().is_empty(),
            "the finish read populated 0 within the grace"
        );
        assert_eq!(tree.leaves(), [] as [std::path::PathBuf; 0]);
        ended(&mut ours);
    }

    /// Acceptance 8: a collector dropped by an unwind kills its domain, a
    /// member that left its group included; the leaf waits for the
    /// session's end.
    #[test]
    fn a_dropped_collector_kills_its_domain_whose_leaf_goes_at_the_sessions_end() {
        let Some(tree) = Delegated::open("unwind") else {
            return;
        };
        let jail = tree.jail(JailLimits::default());
        let (mut ours, theirs) = control();
        let script = format!(
            "exec 3<&0; setsid -f {} </dev/null >/dev/null 2>&1; exec cat >/dev/null",
            daemon(AWAIT_CLOSE)
        );
        let scope = DurableRoot::default().child();
        let started = born(jailed(jail, &script, theirs), &scope);
        pid(&mut ours);
        drop(CollectState::lone(
            started,
            Instant::now(),
            &shell_under(&scope),
        ));
        ended(&mut ours);
        assert!(
            tree.leaf(0).is_dir(),
            "a dropped domain only requests the kill"
        );
        assert!(emptied(&tree.leaf(0)), "the kill empties the leaf");
        tree.end();
        assert!(!tree.leaf(0).exists());
    }
}
