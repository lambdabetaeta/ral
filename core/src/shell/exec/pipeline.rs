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
use crate::process::{LoanSource, StageTerminal, TargetGroup, TerminalGuard, TerminalInput};
use crate::shell::runtime::{Break, Env, Mooring, Settled, Shell, Value};
use std::sync::Arc;
use std::sync::mpsc::Sender;

use super::command::StartFailure;
use super::redirect::Left;
use collect::{CollectState, Event, StageSender};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use collect::{collect_spawned, lone_end};
use group::PipelineGroup;
use launch::{PipelineLaunch, spawn_stage};
use resolve::{StageLaunch, resolve_pipeline};
use route::open_stage_routes;

/// Evaluator entry point for a stage thread.
pub(crate) type StageEval = fn(Arc<Comp>, Env, Left<'_>, &Mooring, &mut Shell) -> Settled<Value>;

/// Run and join stages in a common process group. A partial launch is
/// rolled back and joined before its failure is returned. Stages do not
/// run in tail position. `env` is the pipeline's lexical environment.
pub(crate) fn run(
    stages: &[Arc<Comp>],
    env: &Env,
    eval: StageEval,
    left: Left<'_>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let launches = resolve_pipeline(stages, env, mooring, shell)?;

    let (tx, rx) = std::sync::mpsc::channel();

    let (group, guard, input, terminal) = match shell.target_group(mooring) {
        TargetGroup::Stage(membership) => {
            let terminal = membership.terminal().clone();
            (
                PipelineGroup::joining(membership),
                TerminalGuard::default(),
                TerminalInput::Readable,
                terminal,
            )
        }
        TargetGroup::Session { permit, .. } => {
            // Readable input requires handover to succeed before launch.
            let input = if permit.is_some() {
                TerminalInput::Readable
            } else {
                TerminalInput::Withheld
            };
            let loan_source = permit.map(|permit| permit.loan_source());
            // Capture terminal modes before spawning the anchor.
            let snapshot = loan_source.clone().map(LoanSource::capture);
            let (group, guard) = PipelineGroup::prepare(tx.clone(), snapshot)?;
            let terminal = match loan_source {
                // Grants only narrow: every stage is confined, or a free one may read.
                Some(loan) if shell.confines() => StageTerminal::Loan(loan),
                Some(_) => StageTerminal::Shared,
                // Unlent, the group would be stopped at each read of the terminal.
                None => StageTerminal::withheld(),
            };
            (group, guard, input, terminal)
        }
    };

    let mut collect = CollectState::new(
        rx,
        &group,
        guard,
        shell.dynamic.control.scope.clone(),
        mooring,
    );
    let mut pipeline = PipelineLaunch {
        mooring,
        shell,
        env,
        eval,
        group: &group,
        input,
        terminal,
    };
    let launched = launch(stages, launches, &mut pipeline, &mut collect, &tx);
    // Let the channel close when the last producer drops its sender.
    drop(tx);
    finish(group, collect, launched, left, mooring, shell)
}

/// Roll back before settling a failed start's output, including when no
/// stage registered. A joining pipeline leaves group teardown to its owner.
fn finish(
    group: PipelineGroup,
    mut collect: CollectState,
    launched: Result<(), StartFailure>,
    left: Left<'_>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let failed = launched.err().map(|failure| {
        // Argument order keeps the group alive if rollback unwinds.
        collect.roll_back();
        (*failure.reason, failure.drains)
    });
    let (unstarted, drains) = failed.unzip();
    let value = join(collect, group, unstarted, left, mooring, shell);
    // A failed joined launch may leave descendants holding its streams.
    // The owner must finish rollback before we wait for those drains.
    if let Some(drains) = drains {
        let _ = drains.join_under(&shell.dynamic.control.scope, || {});
    }
    value
}

/// The terminal is ral's again before the anchor ends, so that one of them hears
/// every key. One that ended the last stage may be told only after that end: what
/// the stages left behind is then torn down all the same.
fn join(
    mut collect: CollectState,
    mut group: PipelineGroup,
    unstarted: Option<Break>,
    left: Left<'_>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    collect.drive();
    collect.vacate();
    group.end_anchor();
    if let Some(cause) = shell.dynamic.control.scope.cause() {
        collect.cancel_all(cause);
    }
    let value = collect.fold(unstarted, left, mooring, shell);
    drop(group);
    value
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
        let handle = spawn_stage(
            stage,
            launch,
            route,
            pipeline,
            StageSender { ix, tx: tx.clone() },
        )?;
        collect.push(handle);
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::collect::{Event, StageObservation, StageSender};
    use super::stage::StageHandle;
    use super::{CollectState, PipelineGroup, finish};
    use crate::process::{CancelCause, Launch, Placement, Scope, ScopeNode, SessionScope};
    use crate::shell::runtime::{Break, End, Mooring};
    use crate::test_helper::eventually;
    use std::time::Duration;

    /// A launch can leave a descendant holding stderr before any stage is
    /// registered. Group rollback must release that pipe.
    #[test]
    fn a_joined_failed_start_rolls_back_before_settling_its_drains() {
        crate::isolated!(
            a_joined_failed_start_rolls_back_before_settling_its_drains,
            || {
                failed_start_rolls_back_before_settling(false);
                failed_start_rolls_back_before_settling(true);
            }
        );
    }

    fn failed_start_rolls_back_before_settling(cancelled: bool) {
        use crate::fact::{LaunchFailure, Reason, WarrantFailure};
        use crate::io::child::Connection;
        use crate::io::{Sink, Source};
        use crate::process::report::{Report, StartupReporter};
        use crate::process::{TerminalGuard, cloexec_socketpair};
        use crate::test_helper::terminal::{WAIT, checkpoints};
        use std::io::Read as _;
        use std::os::fd::OwnedFd;
        use std::sync::{Arc, Mutex, mpsc};

        const MARKER: &[u8] = b"descendant retains stderr\n";
        // Readiness comes after the stderr write; the sleep bounds the descendant.
        const SCRIPT: &str = "(printf 'descendant retains stderr\n' >&2; printf D; \
                              exec /bin/sleep 20) & wait";
        let home = SessionScope::default().child();
        let scope = Scope::clone(&home);
        let (mut ready, output) = cloexec_socketpair().expect("readiness socket");
        ready.set_read_timeout(Some(WAIT)).expect("bound the reads");
        let stdout = Sink::File(Arc::new(std::fs::File::from(OwnedFd::from(output))));
        let (report, writer) = cloexec_socketpair().expect("startup report");
        let reporter = StartupReporter::new(writer.try_clone().expect("duplicate").into())
            .expect("report socket");
        let report = Report::new(report, writer.into());
        let (mut observer, blocker) = checkpoints().expect("sink checkpoints");
        let blocker = Mutex::new(blocker);
        let (capture, bytes) = crate::io::new_buffer();
        let blocking = Sink::heard_by(move |_| {
            let mut blocker = blocker.lock().unwrap();
            blocker.send(b'B').expect("sink entered");
            blocker.expect(b'R').expect("release sink");
        });
        let stderr = Sink::Tee(Box::new(blocking), Box::new(capture));
        let (failed_tx, failed) = mpsc::channel();
        let (settled_tx, settled) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut shell = crate::test_helper::core_shell();
            shell.control_mut().scope = scope;
            let mooring = Mooring::adrift();
            let (tx, rx) = mpsc::channel();
            let (group, _) = PipelineGroup::prepare(tx, None).expect("owner anchor");
            let terminal = TerminalGuard::default();
            let collect = CollectState::new(
                rx,
                &group,
                terminal,
                shell.dynamic.control.scope.clone(),
                &mooring,
            );
            let command = crate::shell::exec::command::tests::joined_startup_report(
                &mut shell, SCRIPT, report,
            );
            let io = Connection::new(&Source::Empty, &stdout, &stderr).expect("captured stderr");
            drop((stdout, stderr));
            let placement = Placement::Join(group.membership(&shell.dynamic.control.scope));
            let Err(failure) = command.start(io, placement, &shell.dynamic.control.scope) else {
                panic!("the startup report must refuse or cancel");
            };
            failed_tx.send(()).expect("the start returned its drains");
            let ending = finish(group, collect, Err(failure), None, &mooring, &mut shell);
            settled_tx.send(()).expect("settled");
            ending
        });
        let mut phase = [0];
        ready
            .read_exact(&mut phase)
            .expect("the descendant is live");
        observer.expect(b'B').expect("the drain is blocked");
        let refusal = LaunchFailure::Warrant(WarrantFailure::MissingSeals);
        if cancelled {
            // The report stays open, so only the cancellation ends the wait on it.
            home.cancel(CancelCause::Aborted);
        } else {
            reporter.refused(refusal.clone());
        }
        failed
            .recv_timeout(WAIT)
            .expect("a failed start returns before joining its drains");
        let mut left = Vec::new();
        ready
            .read_to_end(&mut left)
            .expect("rollback closes the output");
        assert!(left.is_empty(), "{left:?}");
        let premature = settled.recv_timeout(Duration::from_millis(50));
        observer.send(b'R').expect("release the sink");
        assert_eq!(premature, Err(mpsc::RecvTimeoutError::Timeout));
        match worker.join().expect("settlement") {
            Err(Break::Escape(_)) => assert!(cancelled),
            Err(Break::Error(error)) => {
                assert!(!cancelled);
                assert_eq!(error.reason, Reason::Launch(Box::new(refusal)));
            }
            Ok(value) => panic!("a failed start settled as {value:?}"),
        }
        assert_eq!(bytes.take().bytes, MARKER);
    }

    /// §20.8: an `exit` outranks a later stage's failure to start; an error,
    /// which may be a stage's answer to the teardown, doesn't.
    #[test]
    fn a_failed_start_is_ranked_before_the_stages_that_ran() {
        use crate::shell::runtime::{Error, Escape};
        let failure = |said: &str| {
            Break::from(Error::new(crate::fact::Reason::raised(
                std::num::NonZeroU8::MIN,
                said,
            )))
        };
        let stop = || Break::stopped(CancelCause::Interrupted, None);
        for (ran, unstarted, expected) in [
            (Err(Escape::Exit(7).into()), failure("later"), "exit 7"),
            (Err(failure("earlier")), failure("later"), "later"),
            (Err(failure("earlier")), stop(), "interrupted"),
        ] {
            let mut shell = crate::test_helper::core_shell();
            let mooring = Mooring::adrift();
            let (tx, rx) = std::sync::mpsc::channel();
            let (group, _) = PipelineGroup::prepare(tx.clone(), None).expect("anchor");
            let terminal = crate::process::TerminalGuard::default();
            let mut collect = CollectState::new(
                rx,
                &group,
                terminal,
                shell.dynamic.control.scope.clone(),
                &mooring,
            );
            let (stage, _) = StageHandle::fake_thread_for_step_test(StageSender {
                ix: 0,
                tx: tx.clone(),
            });
            collect.push(stage);
            let obs = StageObservation {
                end: End::settled(ran),
                audit: Vec::new(),
                staged: Vec::new(),
            };
            StageSender { ix: 0, tx }.send(Event::Returned(0, obs));
            let ending = finish(
                group,
                collect,
                Err(unstarted.into()),
                None,
                &mooring,
                &mut shell,
            );
            let said = ending.expect_err("no stage ran well").to_string();
            assert!(said.contains(expected), "{said} is not {expected}");
        }
    }

    /// A `sh` that logs each SIGINT or SIGTERM it hears and runs on.
    /// It runs no command: bash can lose a SIGINT that lands as one ends.
    pub(super) struct Trapper(tempfile::TempDir);

    impl Trapper {
        pub(super) fn new() -> Self {
            Self(tempfile::tempdir().expect("a temp dir"))
        }

        fn log(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.path().join(name)).unwrap_or_default()
        }

        pub(super) fn script(&self) -> String {
            let dir = self.0.path().display();
            format!(
                "trap \"echo INT >> {dir}/hits\" INT; trap \"echo TERM >> {dir}/hits\" TERM; \
                 echo $$ > {dir}/ready; while :; do :; done"
            )
        }

        pub(super) fn launch(&self) -> Launch {
            let mut launch = Launch::new("/bin/sh");
            launch.args(["-c", &self.script()]);
            launch
        }

        /// Its pid, once its traps are set.
        pub(super) fn pid(&self) -> i32 {
            eventually(Duration::from_secs(5), || {
                self.log("ready").strip_suffix('\n')?.parse().ok()
            })
            .expect("the trapper never set its trap")
        }

        /// The signals it heard, once `n` are in and one more has had time to come.
        pub(super) fn heard(&self, n: usize) -> Vec<String> {
            let hits = || {
                let log = self.log("hits");
                log.lines().map(str::to_owned).collect::<Vec<_>>()
            };
            eventually(Duration::from_secs(5), || (hits().len() >= n).then_some(()));
            std::thread::sleep(Duration::from_millis(100));
            hits()
        }
    }

    /// What the trapper `src` makes a stage hears of `strike`, before the run
    /// is aborted.
    fn heard_in(src: impl Fn(&str) -> String, strike: fn(&ScopeNode, i32)) -> Vec<String> {
        let trapper = Trapper::new();
        let src = src(&format!("sh -c '{}'", trapper.script()));
        let mut shell = crate::test_helper::core_shell();
        let scope = shell.run_cancel_handle();
        std::thread::scope(|threads| {
            let heard = threads.spawn(|| {
                strike(&scope, trapper.pid());
                let heard = trapper.heard(1);
                scope.cancel(CancelCause::Aborted);
                heard
            });
            let run = crate::protocol::Run::captured(
                src.as_str(),
                crate::source::SourceOrigin::named("<test>"),
            );
            let _ = shell.run_under(&scope, run.into());
            heard.join().expect("striker")
        })
    }

    /// Only the outermost owner signals; no member's waiter repeats it.
    #[test]
    fn a_stage_member_hears_its_owners_signal_once_however_deep() {
        let struck = heard_in(
            |sh| format!("!{{ {sh} }} | /bin/cat"),
            |scope, _| scope.cancel(CancelCause::Interrupted),
        );
        assert_eq!(struck, ["INT"]);
        let nested = heard_in(
            |sh| format!("!{{ {sh} | /bin/cat }} | /bin/cat"),
            |scope, _| scope.cancel(CancelCause::TimedOut),
        );
        assert_eq!(nested, ["TERM"]);
    }

    /// Without a terminal loan, the anchor's report strikes nothing.
    #[test]
    fn a_group_signal_reaches_a_stage_member_once() {
        let heard = heard_in(
            |sh| format!("!{{ {sh} }} | /bin/cat"),
            |_, pid| unsafe {
                libc::kill(-libc::getpgid(pid), libc::SIGINT);
            },
        );
        assert_eq!(heard, ["INT"]);
    }
}
