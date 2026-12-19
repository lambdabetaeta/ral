//! Resolve stage launches, start the stages in a process group, and fold
//! their observations into the pipeline's result.

pub(crate) mod anchor;
mod collect;
mod group;
mod launch;
pub(crate) mod resolve;
mod route;
mod sentinel;
mod stage;
mod thread;

use crate::ir::Comp;
use crate::process::{GroupOwner, TerminalGuard, TerminalInput, TerminalSnapshot};
use crate::shell::runtime::{Env, Mooring, Settled, Shell, Value};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use super::command::StartFailure;
use collect::{CollectState, Event, Slot};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use collect::{collect_spawned, lone_end};
use group::PipelineGroup;
use launch::{PipelineLaunch, spawn_stage};
use resolve::{StageLaunch, resolve_pipeline};
use route::open_stage_routes;

/// Evaluator entry point for a stage thread.
pub(crate) type StageEval = fn(Arc<Comp>, Env, &Mooring, &mut Shell) -> Settled<Value>;

/// A pipeline and the process group its stages join.
pub(crate) struct PipeNode {
    collect: CollectState,
    group: PipelineGroup,
}

impl PipeNode {
    /// Run and join stages in a common process group. A partial launch is
    /// rolled back and joined before its failure is returned. Stages do not
    /// run in tail position. `env` is the pipeline's lexical environment.
    pub(crate) fn run(
        stages: &[Arc<Comp>],
        env: &Env,
        eval: StageEval,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Value> {
        shell.poll()?;
        let launches = resolve_pipeline(stages, env, shell)?;

        // Window start for the sandbox-denial reader.
        let started = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();

        let (group, terminal, input) = match shell.group_owner(mooring) {
            GroupOwner::Stage(membership) => (
                PipelineGroup::joining(membership),
                TerminalGuard::default(),
                TerminalInput::Readable,
            ),
            GroupOwner::Session { permit, .. } => {
                // Readable input requires handover to succeed before launch.
                let input = if permit.is_some() {
                    TerminalInput::Readable
                } else {
                    TerminalInput::Withheld
                };
                // Capture terminal modes before spawning the anchor.
                let snapshot = permit.map(TerminalSnapshot::capture);
                let (group, terminal) = PipelineGroup::prepare(tx.clone(), snapshot)?;
                (group, terminal, input)
            }
        };

        let collect = CollectState::new(
            rx,
            group.group(),
            group.owned(),
            terminal,
            shell.scope.clone(),
            mooring.cleanup_grace,
            started,
        );
        let mut node = Self { collect, group };
        let mut pipeline = PipelineLaunch {
            mooring,
            shell,
            env,
            eval,
            group: &node.group,
            input,
        };
        let launched = launch(stages, launches, &mut pipeline, &mut node.collect, &tx);
        // Let the channel close when the last producer drops its sender.
        drop(tx);
        node.finish(launched, mooring, shell)
    }

    /// Roll back before settling a failed start's output, including when no
    /// stage registered. A joining node leaves group teardown to its owner.
    fn finish(
        mut self,
        launched: Result<(), StartFailure>,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Value> {
        if launched.is_err() {
            self.collect.roll_back();
        }
        let value = self.join(mooring, shell);
        // A failed joined launch may leave descendants holding its streams.
        // The owner must finish rollback before we wait for those drains.
        launched
            .map_err(|failure| failure.settle(&shell.scope))
            .and(value)
    }

    /// End the anchor before folding so queued terminal reports are applied
    /// before the terminal is reclaimed.
    fn join(self, mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
        let Self {
            mut collect,
            mut group,
        } = self;
        collect.drive();
        group.end_anchor();
        let value = collect.fold(mooring, shell);
        drop(group);
        value
    }
}

fn launch(
    stages: &[Arc<Comp>],
    launches: Vec<StageLaunch>,
    pipeline: &mut PipelineLaunch<'_>,
    collect: &mut CollectState,
    tx: &Sender<Event>,
) -> Result<(), StartFailure> {
    let routes = open_stage_routes(stages.len())?;
    for (ix, ((stage, launch), route)) in stages.iter().zip(launches).zip(routes).enumerate() {
        pipeline.shell.poll()?;
        let handle = spawn_stage(stage, launch, route, pipeline, Slot { ix, tx: tx.clone() })?;
        collect.push(handle);
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use crate::process::{CancelCause, ScopeNode};
    use crate::test_helper::eventually;
    use std::path::PathBuf;
    use std::time::Duration;

    /// A launch can leave a descendant holding stderr before any stage is
    /// registered. Group rollback must release that pipe.
    #[test]
    fn a_joined_failed_start_rolls_back_before_settling_its_drains() {
        crate::test_helper::subprocess::isolated(
            "shell::exec::pipeline::tests::a_joined_failed_start_rolls_back_before_settling_its_drains",
            || {
                use super::{CollectState, PipeNode, PipelineGroup};
                use crate::io::child::Connection;
                use crate::io::{Sink, Source};
                use crate::process::{Placement, Scope, SessionScope, TerminalGuard};
                use crate::shell::runtime::{Break, Mooring};
                use crate::test_helper::terminal::{WAIT, checkpoints};
                use std::io::Read as _;
                use std::os::fd::OwnedFd;
                use std::sync::{Arc, Mutex, mpsc};
                use std::time::Instant;

                const MARKER: &[u8] = b"descendant retains stderr\n";
                for cancelled in [false, true] {
                    let home = SessionScope::default().child();
                    let scope = Scope::clone(&home);
                    let (mut ready, output) =
                        crate::process::cloexec_socketpair().expect("readiness socket");
                    ready
                        .set_read_timeout(Some(WAIT))
                        .expect("bound descendant readiness and EOF");
                    let stdout = Sink::File(Arc::new(std::fs::File::from(OwnedFd::from(output))));
                    let (report, writer) =
                        crate::process::cloexec_socketpair().expect("startup report");
                    let reporter = crate::process::report::StartupReporter::new(
                        writer.try_clone().expect("duplicate report writer").into(),
                    )
                    .expect("report socket");
                    let report = crate::process::report::Report::new(report, writer.into());
                    let (mut observer, blocker) = checkpoints().expect("sink checkpoints");
                    let blocker = Mutex::new(blocker);
                    let (capture, bytes) = crate::io::new_buffer();
                    let stderr = Sink::Tee(
                        Box::new(Sink::Watch {
                            line: Arc::new(move |line| {
                                assert_eq!(line, &MARKER[..MARKER.len() - 1]);
                                let mut blocker = blocker.lock().unwrap();
                                blocker.send(b'B').expect("sink entered");
                                blocker.expect(b'R').expect("release sink");
                            }),
                            pending: Vec::new(),
                        }),
                        Box::new(capture),
                    );
                    let (failed_tx, failed_rx) = mpsc::channel();
                    let (done_tx, done_rx) = mpsc::channel();
                    let worker = std::thread::spawn(move || {
                        let mut shell = crate::test_helper::core_shell();
                        shell.scope = scope;
                        let mooring = Mooring::adrift();
                        let (tx, rx) = mpsc::channel();
                        let (group, _) =
                            PipelineGroup::prepare(tx.clone(), None).expect("owner anchor");
                        let collect = CollectState::new(
                            rx,
                            group.group(),
                            group.owned(),
                            TerminalGuard::default(),
                            shell.scope.clone(),
                            mooring.cleanup_grace,
                            Instant::now(),
                        );
                        let command = crate::shell::exec::command::tests::joined_startup_report(
                            &mut shell,
                            // Signal readiness after the stderr write; bound the descendant's life.
                            "(printf 'descendant retains stderr\n' >&2; printf D; exec /bin/sleep 20) & wait",
                            report,
                        );
                        let io = Connection::new(&Source::Empty, &stdout, &stderr)
                            .expect("captured stderr");
                        drop(stdout);
                        drop(stderr);
                        let Err(failure) = command.start(
                            io,
                            Placement::Join(group.membership(&shell.scope)),
                            &shell.scope,
                        ) else {
                            panic!("the startup report must refuse or cancel");
                        };
                        assert_eq!(matches!(*failure.reason, Break::Escape(_)), cancelled);
                        failed_tx
                            .send(())
                            .expect("start returned ownership of drains");
                        drop(tx);
                        let node = PipeNode { collect, group };
                        let settled = node.finish(Err(failure), &mooring, &mut shell);
                        assert_eq!(matches!(settled, Err(Break::Escape(_))), cancelled);
                        if let Err(Break::Error(error)) = &settled {
                            assert!(matches!(&error.reason, crate::fact::Reason::Launch(failure)
                                if matches!(**failure, crate::fact::LaunchFailure::Warrant(crate::fact::WarrantFailure::Magic))));
                        }
                        done_tx.send(settled.is_err()).expect("settled failure");
                    });
                    let mut phase = [0];
                    ready
                        .read_exact(&mut phase)
                        .expect("descendant wrote stderr and is live");
                    assert_eq!(phase, [b'D']);
                    observer.expect(b'B').expect("drain is blocked in the sink");
                    if cancelled {
                        home.cancel(CancelCause::Aborted);
                        // Keep the report open so cancellation ends `first()`.
                    } else {
                        reporter.refused(crate::fact::LaunchFailure::Warrant(
                            crate::fact::WarrantFailure::Magic,
                        ));
                    }
                    failed_rx
                        .recv_timeout(WAIT)
                        .expect("failed start must return before joining drains");
                    assert_eq!(
                        ready
                            .read(&mut phase)
                            .expect("owner rollback closes descendant output"),
                        0
                    );
                    let premature = done_rx.recv_timeout(Duration::from_millis(200));
                    observer.send(b'R').expect("release sink after rollback");
                    assert!(
                        matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
                        "failure escaped before drain settlement: {premature:?}"
                    );
                    assert!(
                        done_rx
                            .recv_timeout(WAIT)
                            .expect("settlement completes after release")
                    );
                    worker.join().expect("pipeline settlement worker");
                    let retained = bytes.take();
                    assert_eq!(retained.bytes, MARKER);
                    assert_eq!(retained.total, MARKER.len() as u64);
                    assert!(retained.is_whole());
                }
            },
        );
    }

    /// A `sh` that appends a line to `hits` for every SIGINT or SIGTERM it
    /// hears and carries on, writing its pid to `ready` once the trap is set.
    struct Trapper(tempfile::TempDir);

    impl Trapper {
        fn new() -> Self {
            Self(tempfile::tempdir().expect("a temp dir"))
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn script(&self) -> String {
            format!(
                "trap \"echo x >> {}\" INT TERM; echo $$ > {}; while :; do sleep 0.05; done",
                self.path("hits").display(),
                self.path("ready").display(),
            )
        }

        fn command(&self) -> String {
            format!("sh -c '{}'", self.script())
        }

        fn pid(&self) -> i32 {
            eventually(Duration::from_secs(5), || {
                let read = std::fs::read_to_string(self.path("ready")).unwrap_or_default();
                read.strip_suffix('\n').and_then(|p| p.parse().ok())
            })
            .expect("the trapper never set its trap")
        }

        fn hits(&self) -> usize {
            std::fs::read_to_string(self.path("hits"))
                .unwrap_or_default()
                .lines()
                .count()
        }
    }

    /// Call `strike` after the child installs its signal traps.
    fn run_struck(src: &str, trapper: &Trapper, strike: impl FnOnce(&ScopeNode, i32) + Send) {
        let mut shell = crate::test_helper::core_shell();
        let scope = shell.run_cancel_handle();
        std::thread::scope(|s| {
            s.spawn(|| strike(&scope, trapper.pid()));
            let _ = shell.run_under(
                &scope,
                crate::shell::run::RunRequest::from(crate::protocol::Run::captured(
                    src,
                    crate::source::SourceOrigin::named("<test>"),
                )),
            );
        });
    }

    /// A member waiter must not repeat the owner's group signal.
    #[test]
    fn a_struck_frame_signals_a_stage_member_once() {
        let trapper = Trapper::new();
        run_struck(
            &format!("!{{ {} }} | /bin/cat", trapper.command()),
            &trapper,
            |scope, _| {
                scope.cancel(CancelCause::Interrupted);
            },
        );
        assert_eq!(trapper.hits(), 1);
    }

    /// Without a terminal loan, the anchor's report does not trigger signal
    /// delivery. Abort ends the trapper without a grace signal.
    #[test]
    fn a_group_signal_reaches_a_stage_member_once() {
        let trapper = Trapper::new();
        run_struck(
            &format!("!{{ {} }} | /bin/cat", trapper.command()),
            &trapper,
            |scope, pid| {
                let pid = rustix::process::Pid::from_raw(pid).expect("a live pid");
                let pgid = rustix::process::getpgid(Some(pid)).expect("the trapper's group");
                unsafe { libc::kill(-pgid.as_raw_nonzero().get(), libc::SIGINT) };
                eventually(Duration::from_secs(5), || {
                    (trapper.hits() > 0).then_some(())
                })
                .expect("the trapper never heard SIGINT");
                // Allow time for a duplicate signal to arrive.
                std::thread::sleep(Duration::from_millis(300));
                scope.cancel(CancelCause::Aborted);
            },
        );
        assert_eq!(trapper.hits(), 1);
    }

    /// Nested members receive SIGTERM from the outer owner without duplicates.
    #[test]
    fn a_nested_pipelines_member_hears_the_outer_owner_once() {
        let trapper = Trapper::new();
        run_struck(
            &format!("!{{ {} | /bin/cat }} | /bin/cat", trapper.command()),
            &trapper,
            |scope, _| scope.cancel(CancelCause::TimedOut),
        );
        assert_eq!(trapper.hits(), 1);
    }

    /// Rollback applies Ctrl-C received during launch. The stage traps both
    /// signals so the grace wait lets the anchor report Ctrl-C before the kill.
    #[test]
    fn a_key_heard_while_a_launch_failed_is_struck() {
        crate::test_helper::subprocess::isolated(
            "shell::exec::pipeline::tests::a_key_heard_while_a_launch_failed_is_struck",
            || {
                use super::stage::StageHandle;
                use super::{CollectState, PipeNode, PipelineGroup, Slot};
                use crate::shell::runtime::Mooring;

                let trapper = Trapper::new();
                let mut shell = crate::test_helper::core_shell();
                let mooring = Mooring::adrift();
                let frame = crate::process::SessionScope::default().child();
                let (tx, rx) = std::sync::mpsc::channel();
                let (group, _) = PipelineGroup::prepare(tx.clone(), None).expect("anchor spawns");
                let mut cmd = crate::process::Launch::new("/bin/sh");
                cmd.args(["-c", &trapper.script()]);
                let child = cmd
                    .spawn(
                        crate::process::Placement::Join(group.membership(&frame)),
                        &frame,
                    )
                    .expect("spawn the trapper into the group")
                    .child;
                let mut collect = CollectState::new(
                    rx,
                    group.group(),
                    group.owned(),
                    {
                        let lease =
                            crate::process::TerminalLease::mint_at_startup(true).expect("lease");
                        let permit = crate::process::TerminalAccess::Leased
                            .reach(Some(&lease), &frame, true)
                            .expect("permit");
                        crate::process::TerminalSnapshot::capture(permit).assumed()
                    },
                    shell.scope.clone(),
                    mooring.cleanup_grace,
                    std::time::Instant::now(),
                );
                collect.push(StageHandle::for_test(Slot { ix: 0, tx }, child));
                let pid = trapper.pid();
                // Model terminal delivery to the whole process group.
                group
                    .owned()
                    .expect("owning group")
                    .signal(crate::process::Signal::new(libc::SIGINT));

                let mut node = PipeNode { collect, group };
                node.collect.roll_back();
                let _ = node.join(&mooring, &mut shell);
                assert_eq!(
                    frame.cause(),
                    Some(CancelCause::Interrupted),
                    "a key heard during the launch must be struck on the run's node"
                );
                assert_ne!(
                    unsafe { libc::kill(pid, 0) },
                    0,
                    "the started stage must be torn down"
                );
            },
        );
    }
}
