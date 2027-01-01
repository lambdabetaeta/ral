//! Command domain disposition and cleanup failure precedence.

use super::*;

mod failed {
    use super::super::super::super::record::CommandRecord;
    use super::super::tests::{told, window};
    use super::*;
    use crate::fact::{DomainFailure, DomainStep, Failure, LaunchFailure, Reason};
    use crate::process::domain::{CgroupNotice, Session};
    use crate::shell::runtime::Provenance;

    /// Use a distinct source to check failure provenance.
    fn frame() -> StageFrame {
        StageFrame {
            provenance: Provenance::live("stage", crate::test_helper::passage("s", "a | b", 3..5)),
            record: CommandRecord::silent(),
        }
    }

    fn cleanup_failure() -> DomainFailure {
        DomainFailure::Os {
            domain: "ral-exec/session-0/exec-0".into(),
            step: DomainStep::Kill,
            cause: (&std::io::Error::from(std::io::ErrorKind::PermissionDenied)).into(),
        }
    }

    fn failed_cleanup() -> (Cleanup, &'static Session) {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        (Err((cleanup_failure(), session, "tool".into())), session)
    }

    /// The displaced program error stays as context, with what delivery added.
    #[test]
    fn a_failed_cleanup_displaces_success_and_the_programs_error() {
        let program = Error::new(Reason::process("tool", Failure::Exited(1)));
        let read = Err(std::io::Error::other("test drain read").into());
        let undelivered = delivered(Err(program.clone().into()), read, "tool");
        let exited = "exited with status 1";
        for (ending, kept) in [
            (Ok(()), &[][..]),
            (Err(program.into()), &[exited]),
            (undelivered, &[exited, "test drain read"]),
        ] {
            let (cleanup, session) = failed_cleanup();
            let Err(Break::Error(error)) = amend(ending, cleanup) else {
                panic!("a failed cleanup is an error")
            };
            let failure = Reason::Launch(Box::new(LaunchFailure::Domain(cleanup_failure())));
            assert_eq!(error.reason, failure);
            let context = error.context().unwrap_or_default();
            assert_eq!(context.is_empty(), kept.is_empty());
            assert!(kept.iter().all(|part| context.contains(part)), "{context}");
            assert!(session.take_notices().is_empty());
        }
    }

    #[test]
    fn a_failed_cleanup_under_an_exit_or_a_stop_is_queued() {
        let stop = Break::stopped(CancelCause::Interrupted, None);
        for (halt, expected) in [(Escape::Exit(3).into(), "exit 3"), (stop, "Interrupted")] {
            let (cleanup, session) = failed_cleanup();
            let ending = amend(Err(halt), cleanup).map(|()| Value::UNIT);
            assert_eq!(told(ending), expected);
            assert!(matches!(
                session.take_notices().as_slice(),
                [CgroupNotice::CleanupFailed { command, .. }] if command == "tool"
            ));
        }
    }

    /// Make `cgroup.kill` a directory to force cleanup failure after a stage
    /// dies from a collector-sent cause.
    fn observed_after_sending(cause: CancelCause) -> (End, Vec<CgroupNotice>) {
        let shell = crate::test_helper::core_shell();
        let scope = crate::process::SessionScope::default().child();
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let domain = session.stand_in_leaf();
        std::fs::create_dir(root.path().join("exec-0/cgroup.kill")).unwrap();
        let stage = StageEnd::External {
            end: ExternalEnd {
                domain: Some(domain),
                frame: Some(Box::new(frame())),
                ..ExternalEnd::bare()
            },
            outcome: WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL)),
            sent: Some(cause),
            abandoned: false,
        };
        let end = stage.settle(&shell, window(&scope)).end;
        (end, session.take_notices())
    }

    /// The stage's frame claims the domain kill failure after a successful cut.
    #[test]
    fn a_failed_kill_after_a_cut_this_collector_sent_is_the_stages_failure() {
        match observed_after_sending(CancelCause::ReaderGone) {
            (End::Err(error), notices) => {
                assert!(
                    matches!(
                        &error.reason,
                        Reason::Launch(failure) if matches!(
                            &**failure,
                            LaunchFailure::Domain(DomainFailure::Os {
                                step: DomainStep::Kill,
                                ..
                            })
                        )
                    ),
                    "{error:?}"
                );
                assert_eq!(error.provenance, Some(frame().provenance));
                assert!(notices.is_empty());
            }
            (other, _) => {
                panic!("a cut stage succeeded, so its cleanup failure is its own: {other:?}")
            }
        }
    }

    #[test]
    fn a_failed_kill_under_a_stop_this_collector_sent_is_queued() {
        for cause in [CancelCause::Interrupted, CancelCause::Aborted] {
            let (end, notices) = observed_after_sending(cause);
            assert!(matches!(end, End::Ok(_)), "{cause:?}: {end:?}");
            assert!(
                matches!(
                    notices.as_slice(),
                    [CgroupNotice::CleanupFailed {
                        failure: DomainFailure::Os {
                            step: DomainStep::Kill,
                            ..
                        },
                        ..
                    }]
                ),
                "{cause:?}"
            );
        }
    }
}

/// Stand-in leaves record kill requests in a regular file at `cgroup.kill`.
mod disposition {
    use super::super::super::stage::StageKind;
    use super::*;
    use crate::fact::{DomainFailure, DomainStep};
    use crate::process::domain::{CgroupNotice, Session};
    use crate::process::jail::Identity;
    use std::path::{Path, PathBuf};

    fn put(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn failed_at(cleanup: Cleanup, at: DomainStep) {
        match cleanup {
            Err((DomainFailure::Os { step, .. }, ..)) if step == at => {}
            Err((failure, ..)) => panic!("expected a failure to {at:?}: {failure:?}"),
            Ok(()) => panic!("expected a failure to {at:?}"),
        }
    }

    /// Mark the stand-in leaf as populated.
    fn populate(leaf: &Path) {
        put(&leaf.join("cgroup.events"), "populated 1\n");
        put(
            &leaf.join("cgroup.procs"),
            &format!("{}\n", std::process::id()),
        );
        put(&leaf.join("pids.current"), "1");
    }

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
        let (domain, drains) = (Some(session.stand_in_leaf()), Drains::default());
        let leaf = root.path().join("exec-0");
        put(&leaf.join("cgroup.kill"), "");
        prepare(&leaf);
        let scope = crate::process::SessionScope::default().child();
        if let Some(cause) = scoped {
            scope.cancel(cause);
        }
        let window = Window {
            scope: &scope,
            owned: None,
            teardown,
        };
        let (cause, cleanup, delivery) = drained(domain, drains, sent, window);
        delivery.expect("no output drains");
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
        assert!(session.take_notices().is_empty());
    }

    /// Adoption returns without waiting for remaining processes.
    #[test]
    fn with_no_cause_a_populated_domain_is_adopted_not_killed() {
        let (cause, cleanup, session, root) = settled(populate, None, None, None);
        assert_eq!(cause, None);
        assert!(cleanup.is_ok());
        assert_eq!(read(&root.path().join("exec-0/cgroup.kill")), "");
        assert!(matches!(
            session.take_notices().as_slice(),
            [CgroupNotice::Adopted { command, total: 1, .. }] if command == "stand-in"
        ));
        assert_eq!(session.retained_cgroups().len(), 1);
    }

    /// What root's command left running is root's, so it is never adopted.
    #[test]
    fn with_no_cause_roots_populated_domain_is_killed_not_adopted() {
        let root = tempfile::tempdir().unwrap();
        let session = Session::stand_in(root.path());
        let leaf = root.path().join("exec-0");
        let domain = session.stand_in_leaf_of(Identity::Root);
        put(&leaf.join("cgroup.kill"), "");
        populate(&leaf);
        let scope = crate::process::SessionScope::default().child();
        let window = Window {
            scope: &scope,
            owned: None,
            teardown: None,
        };
        let (cause, cleanup, _) = drained(Some(domain), Drains::default(), None, window);
        assert_eq!(cause, None);
        assert_eq!(read(&leaf.join("cgroup.kill")), "1");
        assert!(
            matches!(cleanup, Err((DomainFailure::Outlived { .. }, ..))),
            "a stand-in never empties"
        );
        assert!(session.take_notices().is_empty(), "nothing was adopted");
        assert!(session.retained_cgroups()[0].unkilled);
    }

    /// On an unreadable population, report the failure and hand off cleanup
    /// to the session.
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
        assert_eq!(session.retained_cgroups().len(), 1);
    }

    /// Every cancellation source requests a kill. The stand-in kill file
    /// prevents removal, so cleanup reports that failure.
    #[test]
    fn every_cause_in_force_kills_the_domain() {
        let cases = [
            // Cancellation sent to this stage.
            (
                Some(CancelCause::Interrupted),
                None,
                None,
                Some(CancelCause::Interrupted),
            ),
            // Cancellation inherited from the scope.
            (
                None,
                Some(CancelCause::Cancelled),
                None,
                Some(CancelCause::Cancelled),
            ),
            (None, Some(CancelCause::ReaderGone), None, None),
            // Teardown started by a sibling.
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
            assert!(session.take_notices().is_empty());
        }
    }

    /// Attach a stand-in leaf to a killed child and return its kill file.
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
                terminal: TerminalGuard::default(),
                run_output: false,
                end: ExternalEnd {
                    domain: Some(domain),
                    ..ExternalEnd::bare()
                },
            }),
            None,
            StageSender { ix, tx: tx.clone() },
        ));
        kill
    }

    /// Teardown reaches domains whose stage exits were already filed.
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

    /// Drop requests kills for filed domains too and leaves removal to the session.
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

/// Live cgroup tests opt in through `RAL_TEST_CGROUP_ROOT`. Helpers report
/// readiness over a control socket and wait for closure under a hard timeout.
#[cfg(seccomp)]
mod guest {
    use super::*;
    use crate::process::domain::tests::{
        Delegated, control, delegated_root, emptied, ended, pid, populated, said,
    };
    use crate::process::jail::{Identity, JailLimits, Network};
    use crate::process::{Launch, Ownership, SessionScope, StdioSpec};
    use crate::shell::run::{RunReport, RunRequest};
    use std::io::Write;
    use std::os::fd::OwnedFd;

    /// Report the `timeout` PID on control fd 3 before running `then`.
    fn daemon(then: &str) -> String {
        format!("timeout 60 sh -c 'echo $PPID >&3; {then}'")
    }

    /// Wait for the test to close the control socket.
    const AWAIT_CLOSE: &str = "exec cat <&3 >/dev/null";

    fn session() -> &'static crate::process::domain::Session {
        crate::process::domain::session().expect("the helper installed its session")
    }

    fn reading(stdin: OwnedFd) -> Shell {
        let runtime = crate::Builtins::default().install(crate::Runtime::bare_on(
            crate::authority::policy::Baseline::of_host().expect("the host's baseline"),
            crate::io::terminal::TerminalState::default(),
            crate::io::Source::Reader(std::sync::Arc::new(crate::io::SourceReader::file(
                std::fs::File::from(stdin),
            ))),
        ));
        Shell::fresh(runtime.into(), crate::test_helper::process_cwd(), true)
    }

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

    /// Connect the guest shell's stdin to the helper's control socket.
    fn guest(test: &str) -> (Delegated, Shell, std::os::unix::net::UnixStream) {
        let tree = Delegated::open(test).expect("the outer test opted in");
        tree.install();
        let (ours, theirs) = control();
        (tree, reading(theirs), ours)
    }

    /// The command returns its output. Its daemon is adopted and killed at session end.
    fn adopts_a_daemon(test: &str, leaves: &str) {
        let (tree, mut shell, mut ours) = guest(test);
        let scope = shell.run_cancel_handle();
        let src = format!("/bin/sh -c #'exec 3<&0; {leaves}; printf own'#");
        let (end, stdout, stderr) = ran(&mut shell, &scope, &src, None);
        assert!(matches!(end, End::Ok(_)), "{end:?}");
        assert_eq!(stdout, "own");
        let daemon_pid = pid(&mut ours);
        assert!(
            stderr.contains(&format!("({daemon_pid})")) && stderr.contains("The session adopted"),
            "{stderr}"
        );
        assert!(!stderr.contains("still held"), "{stderr}");
        assert!(populated(&tree.leaf(0)), "the daemon outlives its command");
        let rows = session().retained_cgroups();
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
                &format!("(exec >/dev/null 2>&1; {} &)", daemon(AWAIT_CLOSE)),
            )
        );
    }

    /// The daemon forks, calls `setsid`, and closes its standard streams.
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

    /// Capture finishes at command exit. Later writes by its daemon are discarded.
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
                let daemon_pid = pid(&mut ours);
                assert!(
                    stderr.contains(&format!("({daemon_pid})"))
                        && stderr.contains("which still held its stdout;"),
                    "{stderr}"
                );
                ours.write_all(b"go\n").expect("release the daemon");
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

    #[test]
    fn an_upstream_daemon_is_adopted_at_the_fold() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(an_upstream_daemon_is_adopted_at_the_fold, || {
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
            let daemon_pid = pid(&mut ours);
            assert_eq!(stderr.matches(" left ").count(), 1, "{stderr}");
            assert!(
                stderr.contains(&format!("({daemon_pid})")) && stderr.contains("echo upstream"),
                "{stderr}"
            );
            assert_eq!(
                tree.leaves().len(),
                1,
                "the downstream's domain is released"
            );
            let rows = session().retained_cgroups();
            assert!(
                matches!(&rows[..], [row] if row.command.contains("echo upstream")),
                "{rows:?}"
            );
            drop(shell);
            tree.end();
            ended(&mut ours);
        });
    }

    #[test]
    fn cancelling_the_pipeline_kills_an_upstream_daemon() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(cancelling_the_pipeline_kills_an_upstream_daemon, || {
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
                session().retained_cgroups(),
                [] as [crate::process::domain::RetainedCgroupRow; 0]
            );
            drop(shell);
            ended(&mut ours);
            tree.end();
        });
    }

    /// A reader-gone cut kills its stage's domain; downstream processes are adopted.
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
            // EOF verifies that the upstream domain's socket holders exited.
            ended(&mut ours);
            let rows = session().retained_cgroups();
            assert!(
                matches!(&rows[..], [row] if row.command.contains("echo downstream") && row.tasks > 0),
                "{rows:?}"
            );
            tree.end();
        });
    }

    /// A timeout removes the domain without a cleanup notice.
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

    fn start_leader(launch: Launch, scope: &Scope) -> Started {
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
            denials: None,
            drains: Drains::default(),
        }
    }

    fn shell_under(scope: &Scope) -> Shell {
        let mut shell = crate::test_helper::core_shell();
        shell.control_mut().scope = Scope::clone(scope);
        shell
    }

    /// Run the jailed command under a hard timeout with control stdin. The shell
    /// ahead of `timeout` dies of a signal, where not every `timeout` does.
    fn jailed(
        jail: crate::process::jail::GuestJail,
        identity: Identity,
        script: &str,
        stdin: OwnedFd,
    ) -> Launch {
        let mut launch = Launch::new("/bin/sh");
        let bounded = "exec 3<&0; timeout 60 /bin/sh -c \"$1\" <&3 3<&- & exec 3<&- <&-; wait";
        launch
            .args(["-c", bounded, "sh", script])
            .stdin(StdioSpec::from_owned(stdin))
            .stdout(StdioSpec::Null)
            .stderr(StdioSpec::Null);
        launch
            .apply_guest_jail(
                jail,
                identity,
                Ownership::Kept,
                Network::Shared,
                crate::authority::sandbox::confinement_programs().expect("the deny-set compiles"),
                "test".into(),
            )
            .unwrap_or_else(|why| panic!("jail: {why:?}"));
        launch
    }

    /// Cancellation drains a fork loop to `populated 0` before removing its leaf.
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
        let scope = SessionScope::default().child();
        let started = start_leader(jailed(jail, Identity::Work, script, theirs), &scope);
        pid(&mut ours);
        scope.cancel(CancelCause::Cancelled);
        let ending = started.collect(&shell_under(&scope));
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
            jail.session.take_notices().is_empty(),
            "the finish read populated 0 within the grace"
        );
        assert_eq!(tree.leaves(), [] as [std::path::PathBuf; 0]);
        ended(&mut ours);
    }

    /// What an install starts is root's, which the engine is no longer.
    #[test]
    fn a_cancelled_install_ends_with_all_it_started() {
        if delegated_root().is_none() {
            return;
        }
        crate::isolated!(a_cancelled_install_ends_with_all_it_started, || {
            let tree = Delegated::open("install").expect("the outer test opted in");
            tree.install();
            let (mut ours, theirs) = control();
            let script = format!(
                "exec 3<&0; setsid -f {} </dev/null >/dev/null 2>&1; exec cat >/dev/null",
                daemon(AWAIT_CLOSE)
            );
            let jail = crate::process::jail::guest().expect("a guest");
            let scope = SessionScope::default().child();
            let started = start_leader(jailed(jail, Identity::Root, &script, theirs), &scope);
            let member = pid(&mut ours);
            // SAFETY: signal 0 only asks; the member lives until the cancel.
            assert_eq!(unsafe { libc::kill(member.cast_signed(), 0) }, -1);
            scope.cancel(CancelCause::Cancelled);
            let ending = started.collect(&shell_under(&scope));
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
            ended(&mut ours);
            assert!(session().take_notices().is_empty());
            assert_eq!(tree.leaves(), [] as [std::path::PathBuf; 0]);
            tree.end();
        });
    }

    /// Unwind kills domain members outside the process group too; the session
    /// removes the leaf.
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
        let scope = SessionScope::default().child();
        let started = start_leader(jailed(jail, Identity::Work, &script, theirs), &scope);
        pid(&mut ours);
        drop(CollectState::lone(started, &shell_under(&scope)));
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
