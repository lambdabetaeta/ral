use super::super::super::record::CommandRecord;
#[cfg(unix)]
use super::super::group::PipelineGroup;
use super::super::stage::StageKind;
#[cfg(unix)]
use super::super::tests::Trapper;
use super::*;
use crate::io::child::Drains;
#[cfg(unix)]
use crate::io::{Sink, Source, child::Connection};
#[cfg(unix)]
use crate::process::{Launch, Membership, Placement, Signal, StdioSpec};
use crate::process::{Scope, SessionScope};
use crate::shell::run::tests::verdict;
use crate::shell::runtime::{Error, Escape, Observed, Stop};
#[cfg(unix)]
use crate::test_helper::eventually;

/// For a guard whose test looks at no modes.
#[cfg(unix)]
pub(in super::super) fn stand_in() -> std::fs::File {
    tempfile::tempfile().expect("a stand-in terminal")
}

#[cfg(unix)]
fn joining(group: &PipelineGroup) -> Placement {
    Placement::Join(group.membership(&Scope::clone(&SessionScope::default().child())))
}

/// Terminal capture requires an isolated helper.
#[cfg(unix)]
pub(in super::super) fn assumed_terminal(
    terminal: std::fs::File,
    home: &crate::process::ScopeNode,
) -> TerminalGuard {
    let lease = crate::process::TerminalLease::new(terminal);
    let permit = crate::process::TerminalAccess::Leased
        .reach(Some(&lease), home)
        .expect("permit");
    permit
        .loan_source()
        .capture()
        .lent(crate::process::Pgid::of_child(std::process::id()))
}

fn stage_frame(shell: &Shell, record: CommandRecord) -> StageFrame {
    StageFrame {
        provenance: shell.frame(),
        record,
    }
}

pub(super) fn window(scope: &Scope) -> Window<'_> {
    Window {
        scope,
        owned: None,
        teardown: None,
    }
}

/// A settlement in words, noting whether a stop names a scope.
pub(super) fn told(settled: Settled<Value>) -> String {
    let named = matches!(
        &settled,
        Err(Break::Escape(Escape::Stopped(Stop { owner: Some(_), .. })))
    );
    let verdict = verdict(&End::settled(settled));
    if named {
        format!("{verdict}, named")
    } else {
        verdict
    }
}

fn error(status: i32) -> Break {
    let failure = crate::fact::Failure::Exited(status);
    Error::new(crate::fact::Reason::process("tool", failure)).into()
}

fn exit(code: u8) -> Break {
    Escape::Exit(code).into()
}

fn stop(cause: CancelCause, owner: &Scope) -> Break {
    Break::stopped(cause, Some(owner.id()))
}

/// `Error < Exit < Stopped`, stops by cause and ties by launch order.
#[test]
fn breaks_join_by_rank_earlier_stage_breaking_ties() {
    use CancelCause::{Interrupted, ReaderGone, TimedOut};
    let other = SessionScope::default().child();
    let loose = |cause| Break::stopped(cause, None);
    for (held, new, expected) in [
        (error(7), error(9), "tool: exited with status 7"),
        (exit(1), exit(2), "exit 1"),
        (error(7), exit(3), "exit 3"),
        (exit(3), error(7), "exit 3"),
        (exit(1), loose(Interrupted), "Interrupted"),
        (loose(Interrupted), exit(1), "Interrupted"),
        (loose(Interrupted), loose(TimedOut), "TimedOut"),
        (loose(Interrupted), stop(Interrupted, &other), "Interrupted"),
        (loose(ReaderGone), error(7), "ReaderGone"),
        (
            stop(ReaderGone, &other),
            error(7),
            "tool: exited with status 7",
        ),
        (
            error(7),
            stop(ReaderGone, &other),
            "tool: exited with status 7",
        ),
        (stop(ReaderGone, &other), exit(1), "exit 1"),
    ] {
        let pair = format!("{held:?} then {new:?}");
        assert_eq!(told(Err(stronger(held, new))), expected, "{pair}");
    }
}

// ── Groups of real processes ─────────────────────────────────────────

#[cfg(unix)]
fn owning_pipeline() -> (PipelineGroup, CollectState, Sender<Event>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let (group, _) = PipelineGroup::prepare(tx.clone(), None).expect("anchor spawns");
    let scope = Scope::clone(&SessionScope::default().child());
    let terminal = TerminalGuard::default();
    let mut collect = CollectState::new(rx, &group, terminal, scope, &Mooring::adrift());
    collect.cleanup_grace = Duration::ZERO;
    (group, collect, tx)
}

/// A stage running `sleep 30 & echo $!; {then}`, and the pid of the
/// grandchild that sleeps, deaf to SIGTERM.
#[cfg(unix)]
fn spawn_stage_with_grandchild(
    placement: Placement,
    then: &str,
) -> (crate::process::ChildHandle, i32) {
    use std::io::BufRead as _;
    let mut launch = Launch::new("/bin/sh");
    launch
        .args([
            "-c",
            &format!("trap '' TERM; sleep 30 & trap - TERM; echo $!; {then}"),
        ])
        .stdout(StdioSpec::Piped);
    let mut child = launch
        .spawn(placement, &SessionScope::default().child())
        .expect("spawn /bin/sh")
        .child;
    let mut line = String::new();
    std::io::BufReader::new(child.take_stdout().expect("stdout piped"))
        .read_line(&mut line)
        .expect("read the grandchild's pid");
    (child, line.trim().parse().expect("a pid"))
}

#[cfg(unix)]
fn assert_dies(pid: i32) {
    let dead = eventually(Duration::from_secs(5), || {
        (unsafe { libc::kill(pid, 0) } != 0).then_some(())
    });
    if dead.is_none() {
        unsafe { libc::kill(pid, libc::SIGKILL) };
        panic!("pid {pid} outlived the collector's forced end");
    }
}

/// The grandchild distinguishes a group kill from a stage's.
#[cfg(unix)]
#[test]
fn a_collector_dropped_short_of_observation_kills_thegroup() {
    let (group, mut collect, tx) = owning_pipeline();
    let (child, pid) = spawn_stage_with_grandchild(joining(&group), "wait");
    collect.push(StageHandle::for_test(StageSender { ix: 0, tx }, child));
    drop(collect);
    assert_dies(pid);
}

#[cfg(unix)]
#[test]
fn a_collector_that_observed_every_stage_kills_nothing() {
    let (group, mut collect, tx) = owning_pipeline();
    let (child, pid) = spawn_stage_with_grandchild(joining(&group), "exit 0");
    collect.push(StageHandle::for_test(StageSender { ix: 0, tx }, child));
    collect.drive();
    drop(collect);
    let survived = unsafe { libc::kill(pid, libc::SIGKILL) } == 0;
    assert!(survived, "ordinary settlement killed a group member");
}

/// A stage that moved to a group of its own ends with it, killed or dead of its
/// grace signal.
#[cfg(unix)]
#[test]
fn a_stage_that_left_the_group_is_killed_with_the_group_it_leads() {
    for cause in [CancelCause::Aborted, CancelCause::TimedOut] {
        let (_group, mut collect, tx) = owning_pipeline();
        let (child, grandchild) = spawn_stage_with_grandchild(Placement::NewSession, "wait");
        collect.push(StageHandle::for_test(StageSender { ix: 0, tx }, child));
        let started = Instant::now();
        collect.cancel_all(cause);
        assert!(started.elapsed() < Duration::from_secs(5), "{cause:?}");
        assert_dies(grandchild);
    }
}

/// A joining collector addresses its stage by PID, sparing the owner's group.
#[cfg(unix)]
#[test]
fn a_joining_collector_kills_its_externals_and_stops_as_torn_down() {
    let (owner, _, _tx) = owning_pipeline();
    let joiner = PipelineGroup::joining(owner.membership(&SessionScope::default().child()));
    let (mut collect, tx) = CollectState::for_step_test();
    collect.group = joiner.group();
    collect.owned = joiner.owned();
    let (child, grandchild) = spawn_stage_with_grandchild(joining(&owner), "wait");
    collect.push(StageHandle::for_test(StageSender { ix: 0, tx }, child));
    collect.cancel_all(CancelCause::Aborted);
    assert_eq!(told(fold_of(collect)), "Aborted");
    let spared = unsafe { libc::kill(grandchild, libc::SIGKILL) } == 0;
    assert!(spared, "a joiner killed the owner's group");
}

// ── Collector transitions ────────────────────────────────────────────

fn threads_with(n: usize) -> (CollectState, Vec<Scope>, Sender<Event>) {
    let (mut state, tx) = CollectState::for_step_test();
    let scopes = (0..n)
        .map(|ix| {
            let (handle, scope) =
                StageHandle::fake_thread_for_step_test(StageSender { ix, tx: tx.clone() });
            state.push(handle);
            scope
        })
        .collect();
    (state, scopes, tx)
}

fn returned(ix: usize, settled: Settled<()>) -> Event {
    let obs = StageObservation {
        end: End::settled(settled.map(|()| Value::UNIT)),
        audit: Vec::new(),
        staged: Vec::new(),
    };
    Event::Returned(ix, obs)
}

fn fold_of(state: CollectState) -> Settled<Value> {
    let mut shell = crate::test_helper::core_shell();
    state.fold(None, None, &Mooring::adrift(), &mut shell)
}

#[test]
fn settling_a_stage_arms_its_still_running_writers_edge_but_spares_a_finished_one() {
    let (mut state, _scopes, _tx) = threads_with(4);
    let armed = |state: &CollectState| state.abandoned().collect::<Vec<_>>();
    // The final stage writes to no edge, so arming it is vacuous.
    assert_eq!(armed(&state), [3]);
    for (settling, expected) in [(0, &[3][..]), (1, &[3]), (3, &[2]), (2, &[])] {
        assert!(state.live());
        assert_eq!(step(&mut state, returned(settling, Ok(()))), None);
        assert_eq!(armed(&state), expected, "after stage {settling}");
    }
    assert!(!state.live());
}

#[test]
fn a_write_to_a_dead_edge_cuts_its_writer_unless_it_was_filed() {
    let (mut state, scopes, _tx) = threads_with(2);
    let cut = step(&mut state, Event::Wrote(0));
    assert_eq!(cut, Some(Effect::KillStage(0)));
    state.run(Effect::KillStage(0));
    assert_eq!(scopes[0].cause(), Some(CancelCause::ReaderGone));
    assert_eq!(step(&mut state, returned(0, Err(error(3)))), None);
    assert_eq!(step(&mut state, Event::Wrote(0)), None);
}

#[test]
fn a_settled_stage_records_one_command_only_if_it_was_listened_to() {
    let shell = crate::test_helper::core_shell();
    let settle = |record| {
        let end = StageEnd::External {
            end: ExternalEnd {
                frame: Some(Box::new(stage_frame(&shell, record))),
                ..ExternalEnd::bare()
            },
            outcome: WaitOutcome::Exited(3),
            sent: None,
            abandoned: false,
        };
        end.settle(&shell, window(&SessionScope::default().child()))
            .audit
    };
    assert_eq!(settle(CommandRecord::silent()).len(), 0);
    let recorded = settle(CommandRecord::begun_at(7, "ls", &["-l"], &shell));
    let [observation] = recorded.as_slice() else {
        panic!("one record, got {}", recorded.len())
    };
    assert_eq!(observation.start, 7);
    let Observed::Command(command) = &observation.what else {
        panic!("the stage's record is its command");
    };
    assert_eq!(command.argv, ["ls", "-l"]);
    assert_eq!(command.status, 3);
    assert!(command.error.is_some(), "{command:?}");
}

/// A death is forgiven when it is the one this collector sent, a stop when
/// the scope carries a cancellation, and otherwise the program's failure. An
/// ancestor's reader-gone stop accounts for no stage's death.
#[cfg(unix)]
#[test]
fn an_externals_death_is_charged_to_whoever_sent_it() {
    use CancelCause::{Cancelled, Interrupted, ReaderGone};
    let shell = crate::test_helper::core_shell();
    for (signal, sent, scoped, expected) in [
        (libc::SIGKILL, Some(ReaderGone), None, "()"),
        (libc::SIGTERM, Some(Cancelled), None, "()"),
        (libc::SIGINT, None, Some(Interrupted), "Interrupted, named"),
        (
            libc::SIGINT,
            None,
            None,
            "test: killed by signal 2 (SIGINT)",
        ),
        (
            libc::SIGKILL,
            None,
            None,
            "test: killed by signal 9 (SIGKILL)",
        ),
        (
            libc::SIGKILL,
            None,
            Some(ReaderGone),
            "test: killed by signal 9 (SIGKILL)",
        ),
    ] {
        let scope = SessionScope::default().child();
        if let Some(cause) = scoped {
            scope.cancel(cause);
        }
        let end = StageEnd::External {
            end: ExternalEnd::bare(),
            outcome: WaitOutcome::Signaled(Signal::new(signal)),
            sent,
            abandoned: false,
        };
        let settled = end.settle(&shell, window(&scope)).end.into_settled();
        assert_eq!(told(settled), expected, "{signal}, {sent:?}, {scoped:?}");
    }
}

/// Endings in arrival order, some under a teardown from outside. A stop naming
/// its own stage is consumed; any other stop, or an exit, tears the siblings
/// down; and a stage's break outranks the teardown.
#[test]
fn a_collector_consumes_only_the_stops_that_name_its_stages() {
    use CancelCause::{Cancelled, Interrupted, ReaderGone, Terminated};
    type Ends = fn(&[Scope]) -> [(usize, Settled<()>); 2];
    fn foreign(cause: CancelCause) -> Settled<()> {
        Err(stop(cause, &SessionScope::default().child()))
    }
    const FAILED: &str = "tool: exited with status 3";
    // The teardown from outside, the endings, the teardown left, the verdict.
    let rows: [(Option<CancelCause>, Ends, Option<CancelCause>, &str); 11] = [
        (
            None,
            |s| [(0, Err(stop(ReaderGone, &s[0]))), (1, Ok(()))],
            None,
            "()",
        ),
        (
            None,
            |s| [(1, Err(stop(ReaderGone, &s[1]))), (0, Ok(()))],
            None,
            "()",
        ),
        (None, |_| [(1, Ok(())), (0, Err(error(3)))], None, FAILED),
        (
            None,
            |_| [(0, foreign(ReaderGone)), (1, Ok(()))],
            Some(ReaderGone),
            "ReaderGone, named",
        ),
        (
            None,
            |_| [(0, foreign(Interrupted)), (1, Ok(()))],
            Some(Interrupted),
            "Interrupted, named",
        ),
        (
            None,
            |s| [(0, Err(exit(3))), (1, Err(stop(Cancelled, &s[1])))],
            Some(Cancelled),
            "exit 3",
        ),
        (
            None,
            |s| {
                [
                    (1, Err(Break::stopped(ReaderGone, None))),
                    (0, Err(stop(ReaderGone, &s[0]))),
                ]
            },
            Some(ReaderGone),
            "ReaderGone",
        ),
        (
            Some(Terminated),
            |s| {
                [
                    (0, Err(stop(Terminated, &s[0]))),
                    (1, Err(stop(Terminated, &s[1]))),
                ]
            },
            Some(Terminated),
            "Terminated",
        ),
        (
            Some(Terminated),
            |_| [(0, Ok(())), (1, Ok(()))],
            Some(Terminated),
            "Terminated",
        ),
        (
            Some(Terminated),
            |_| [(0, Err(error(3))), (1, Ok(()))],
            Some(Terminated),
            FAILED,
        ),
        (
            Some(Interrupted),
            |_| [(0, Err(exit(3))), (1, Ok(()))],
            Some(Cancelled),
            "exit 3",
        ),
    ];
    for (row, (outer, ends, teardown, expected)) in rows.into_iter().enumerate() {
        let (mut state, scopes, tx) = threads_with(2);
        for (ix, settled) in ends(&scopes) {
            tx.send(returned(ix, settled)).expect("queue");
        }
        match outer {
            Some(cause) => state.cancel_all(cause),
            None => state.drive(),
        }
        assert_eq!(state.teardown, teardown, "row {row}");
        assert_eq!(told(fold_of(state)), expected, "row {row}");
    }
}

#[test]
fn a_stage_panic_aborts_the_group_even_mid_teardown_and_is_reraised_at_the_fold() {
    for teardown in [None, Some(CancelCause::Interrupted)] {
        let (mut state, scopes, tx) = threads_with(2);
        let boom = StageObservation {
            end: End::Panic("boom".into()),
            audit: Vec::new(),
            staged: Vec::new(),
        };
        tx.send(Event::Returned(0, boom)).expect("queue");
        tx.send(returned(1, Ok(()))).expect("queue");
        match teardown {
            Some(cause) => state.cancel_all(cause),
            None => state.drive(),
        }
        assert_eq!(scopes[0].cause(), teardown);
        assert_eq!(scopes[1].cause(), Some(CancelCause::Aborted));
        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fold_of(state)))
            .expect_err("the fold re-raises");
        assert_eq!(payload.downcast_ref::<String>().unwrap(), "boom");
    }
}

/// The collector can kill its own anchor during a teardown.
#[cfg(unix)]
#[test]
fn an_anchors_death_tears_down_as_terminated_unless_a_teardown_is_underway() {
    for (teardown, expected) in [
        (None, "Terminated"),
        (Some(CancelCause::Interrupted), "Interrupted"),
    ] {
        let (mut state, _scopes, tx) = threads_with(1);
        tx.send(Event::AnchorDied).expect("queue");
        tx.send(returned(0, Ok(()))).expect("queue");
        match teardown {
            Some(cause) => state.cancel_all(cause),
            None => state.drive(),
        }
        assert_eq!(told(fold_of(state)), expected);
    }
}

#[test]
fn a_dropped_collector_writes_terminated_on_its_stages() {
    let (state, scopes, _tx) = threads_with(2);
    drop(state);
    for scope in &scopes {
        assert_eq!(scope.cause(), Some(CancelCause::Terminated));
    }
}

#[test]
fn a_spent_deadline_returns_nothing_even_with_an_event_queued() {
    let (state, tx) = CollectState::for_step_test();
    tx.send(Event::Wrote(0)).expect("queue");
    assert!(state.recv(Some(Instant::now())).is_none());
}

/// A thread stage whose edge no reader took, and the edge's write end.
fn edged_thread() -> (
    CollectState,
    Sender<Event>,
    Arc<crate::io::Edge>,
    os_pipe::PipeWriter,
) {
    let (mut state, tx) = CollectState::for_step_test();
    let (reader, writer) = crate::process::cloexec_pipe().expect("a pipe");
    let edge = crate::io::Edge::new();
    let held = super::super::route::HeldEdge {
        edge: Arc::clone(&edge),
        reader: Arc::new(reader),
        listening: std::cell::Cell::default(),
    };
    let sender = StageSender {
        ix: 0,
        tx: tx.clone(),
    };
    let thread = StageKind::Thread(super::super::thread::ThreadStage::fake().0);
    state.push(StageHandle::new(thread, Some(held), sender));
    (state, tx, edge, writer)
}

#[test]
fn a_sweep_marks_an_abandoned_edge_dead() {
    let (state, _tx, edge, _writer) = edged_thread();
    state.sweep_edges().expect("a sentinel");
    assert!(edge.is_dead());
}

/// The writer might block for ever.  A limit on processes refuses the thread,
/// but binds no root.
#[cfg(target_os = "linux")]
#[test]
fn a_refused_sentinel_ends_the_pipeline_with_its_error() {
    use rustix::process::{Resource, Rlimit, getrlimit, getuid, setrlimit};
    crate::isolated!(a_refused_sentinel_ends_the_pipeline_with_its_error, || {
        if getuid().is_root() {
            return;
        }
        let (mut state, tx, _edge, _writer) = edged_thread();
        tx.send(returned(0, Ok(()))).expect("queue");
        let limit = getrlimit(Resource::Nproc);
        let none = Rlimit {
            current: Some(0),
            ..limit
        };
        setrlimit(Resource::Nproc, none).expect("no more threads");
        state.drive();
        setrlimit(Resource::Nproc, limit).expect("the limit again");
        let said = told(fold_of(state));
        assert!(said.contains("pipeline sentinel"), "{said}");
    });
}

/// The write is larger than the pipe's buffer, so it lands only if read.
#[test]
fn a_teardown_reads_an_abandoned_edge_and_cuts_nothing() {
    let (mut state, tx, edge, mut writer) = edged_thread();
    let (done, wrote) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(std::io::Write::write_all(&mut writer, &vec![0u8; 1 << 20]));
    });
    let reader = std::thread::spawn(move || {
        let wrote = wrote.recv_timeout(Duration::from_secs(2));
        tx.send(returned(0, Ok(()))).expect("the collector listens");
        wrote
    });
    state.cancel_all(CancelCause::Interrupted);
    let wrote = reader.join().expect("reader").expect("the edge is read");
    wrote.expect("the write lands");
    assert!(!edge.is_dead());
}

#[test]
fn a_settle_guard_reports_once_and_a_panic_if_nothing_was_sent() {
    for sent in [true, false] {
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = SettleOnDrop::new(StageSender { ix: 0, tx });
        if sent {
            guard.send(StageObservation::ok());
        } else {
            drop(guard);
        }
        let Ok(Event::Returned(0, obs)) = rx.recv() else {
            panic!("the guard settles its stage")
        };
        match obs.end {
            End::Ok(_) => assert!(sent),
            End::Panic(text) => assert!(!sent && text.contains("without reporting"), "{text}"),
            other => panic!("{other:?}"),
        }
        assert!(rx.recv().is_err(), "the guard releases its sender");
    }
}

// ── Grace ────────────────────────────────────────────────────────────

/// When a child deaf to every grace signal dies of `cause`, a thread stage
/// outliving it.
#[cfg(unix)]
fn death_during_teardown(cause: CancelCause, cleanup_grace: Duration) -> Duration {
    let (mut state, _scopes, tx) = threads_with(1);
    state.cleanup_grace = cleanup_grace;
    let trapper = Trapper::new();
    let child = trapper
        .launch()
        .spawn(Placement::Inherit, &SessionScope::default().child())
        .expect("spawn the trapper")
        .child;
    let sender = StageSender {
        ix: 1,
        tx: tx.clone(),
    };
    state.push(StageHandle::for_test(sender, child));
    let pid = trapper.pid();
    let struck = Instant::now();
    let death = std::thread::spawn(move || {
        assert_dies(pid);
        let died = struck.elapsed();
        tx.send(returned(0, Ok(()))).expect("the collector listens");
        died
    });
    state.cancel_all(cause);
    death.join().expect("the trapper dies")
}

#[cfg(unix)]
#[test]
fn a_kill_waits_out_the_signals_and_the_threads_graces_unless_aborted() {
    let grace = Duration::from_millis(100);
    let died = death_during_teardown(CancelCause::Interrupted, grace);
    assert!(died >= TEARDOWN_GRACE + grace, "{died:?}");
    let died = death_during_teardown(CancelCause::Aborted, Duration::from_mins(1));
    assert!(died < TEARDOWN_GRACE, "{died:?}");
}

/// A stronger cause reaches the stages at once, and a trapper hears its
/// signal only if it differs from the one already sent.
#[cfg(unix)]
#[test]
fn a_stronger_cause_mid_teardown_sends_its_own_signal_once() {
    use CancelCause::{Aborted, Cancelled, Interrupted, Terminated, TimedOut};
    for (first, then, expected) in [
        (Interrupted, Terminated, &["INT", "TERM"][..]),
        (Cancelled, TimedOut, &["TERM"]),
    ] {
        let (mut state, stages, tx) = threads_with(1);
        let home = SessionScope::default().child();
        state.scope = Scope::clone(&home);
        let trapper = Trapper::new();
        let sender = StageSender {
            ix: 1,
            tx: tx.clone(),
        };
        let watch = sender.watch(spawned(trapper.launch()).child);
        state.group = Group::Owns;
        state.owned = Some(GroupHandle::led_by(Arc::clone(&watch)));
        let external = StageKind::External(LiveExternal {
            watch,
            payload: None,
            terminal: TerminalGuard::default(),
            run_output: false,
            end: ExternalEnd::bare(),
        });
        state.push(StageHandle::new(external, None, sender));
        trapper.pid();
        let (reached, heard) = std::thread::scope(|threads| {
            let striker = threads.spawn(|| {
                trapper.heard(1);
                home.cancel(then);
                eventually(Duration::from_secs(5), || {
                    (stages[0].cause() == Some(then)).then_some(())
                });
                let reached = stages[0].cause();
                let heard = trapper.heard(expected.len());
                home.cancel(Aborted);
                tx.send(returned(0, Ok(()))).expect("the collector listens");
                (reached, heard)
            });
            state.cancel_all(first);
            striker.join().expect("striker")
        });
        assert_eq!(reached, Some(then), "the stages hear the stronger cause");
        assert_eq!(heard, expected);
    }
}

// ── Publication after a reader-gone cut ──────────────────────────────

/// Only the producer reads the checkpoint on fd 3 before G;
/// only its stderr holder reads after S. An `echo` of its own process writes
/// late: bash 3.2 keeps what its `printf` could not write, and sends it to fd 3.
#[cfg(unix)]
const CUT_FIXTURE: &str = r"
set -e
exec 3<&0
printf 'first\n' >&2
IFS= read -r go <&3
(
    exec >/dev/null
    IFS= read -r release <&3
    trap '' PIPE
    if /bin/echo late >&2 2>/dev/null; then printf W >&3; else printf H >&3; fi
) &
printf 'suffix\n' >&2
printf S >&3
printf cut
wait
";

#[cfg(unix)]
fn settle_managed_writer(
    shell: &Shell,
    stage: &crate::process::ScopeNode,
    child: crate::test_helper::terminal::Checkpoint,
    filed: &Sender<()>,
) -> Settled<()> {
    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", CUT_FIXTURE]);
    let drains = Connection::new(
        &Source::Empty,
        &shell.dynamic.control.io.stdout,
        &shell.dynamic.control.io.stderr,
    )
    .expect("audited stdout and stderr")
    .install(&mut launch)
    .start(stage)
    .expect("start drains");
    launch.stdin(StdioSpec::from_owned(std::os::fd::OwnedFd::from(child)));
    let spawned = launch
        .spawn(Placement::Inherit, stage)
        .expect("spawn producer");

    let mut collect = CollectState::lone(unconfined(spawned, "sh", drains), shell);
    collect.scope = Scope::clone(stage);
    collect.drive();
    assert!(matches!(
        collect.observed.as_slice(),
        [Some(StageEnd::External {
            outcome: WaitOutcome::Signaled(signal),
            sent: Some(CancelCause::ReaderGone),
            abandoned: false,
            ..
        })] if *signal == Signal::new(libc::SIGKILL)
    ));
    filed.send(()).expect("report the filed cut");
    collect.settle_lone()
}

#[cfg(unix)]
#[test]
fn a_cut_settles_audit_and_worker_output_before_await_can_publish() {
    use crate::shell::concurrency::{Birth, await_handle, spawn_child};
    use crate::shell::exec::capture::with_audit_capture;
    use crate::shell::runtime::CapturePolicy;
    use crate::sync::LockExt as _;
    use crate::test_helper::terminal::{WAIT, checkpoints};
    use std::sync::{Mutex, mpsc};

    crate::isolated!(
        a_cut_settles_audit_and_worker_output_before_await_can_publish,
        || {
            const PREFIX: &[u8] = b"first\nsuffix\n";
            let (mut producer, child) = checkpoints().expect("producer checkpoints");
            let (mut sink, blocker) = checkpoints().expect("sink checkpoints");
            let blocker = Mutex::new(blocker);
            let (filed, cut) = mpsc::channel();
            let (published, audit) = mpsc::channel();
            let mut shell = crate::test_helper::core_shell();
            let mooring = Mooring::adrift();
            let (output, transcript) = crate::io::new_buffer();
            shell.control_mut().io_mut().stdout = output.clone();
            shell.control_mut().io_mut().stderr = output;

            let work = move |mooring: &Mooring, shell: &mut Shell| {
                let Sink::Buffer(worker_bytes) = shell.dynamic.control.io.stderr.clone() else {
                    panic!("spawn must capture worker stderr");
                };
                let watch = Sink::heard_by(move |line| {
                    if line == b"first" {
                        let mut blocker = blocker.lock_ignore_poison();
                        blocker.send(b'B').expect("first delivery");
                        blocker.expect(b'G').expect("release the first delivery");
                    }
                });
                shell.control_mut().io_mut().stderr = Sink::Tee(
                    Box::new(shell.dynamic.control.io.stderr.clone()),
                    Box::new(watch),
                );
                let stage = shell.dynamic.control.scope.child();
                let (_reader, writer) = crate::process::cloexec_pipe().expect("stage edge");
                let edge = crate::io::Edge::new();
                edge.mark_dead();
                shell.control_mut().io_mut().stdout = Sink::Pipe {
                    writer: Arc::new(writer),
                    edge,
                    stage: stage.clone(),
                };

                let trail = shell.local.audit.open(CapturePolicy::Bytes);
                let record = CommandRecord::begun_at(0, "sh", &[], shell);
                let (result, io) = with_audit_capture(shell, |shell| {
                    settle_managed_writer(shell, &stage, child, &filed)
                });
                assert!(
                    matches!(&result, Err(Break::Escape(Escape::Stopped(stop)))
                        if stop.cause == CancelCause::ReaderGone
                            && stop.owner.as_ref() == Some(&stage.id())),
                    "{result:?}"
                );
                record.close(result.as_ref().err(), io, mooring, shell);
                let trail = shell.local.audit.close(trail);
                published.send((trail, worker_bytes)).expect("published");
                Ok(Value::UNIT)
            };
            let birth = Birth::Spawn { title: Some("cut") };
            let worker = spawn_child(&mooring, &mut shell, birth, work).expect("spawn worker");

            sink.expect(b'B').expect("stderr delivery is blocked");
            producer.release_line().expect("release the dead write");
            producer.expect(b'S').expect("the suffix was queued first");
            cut.recv_timeout(WAIT)
                .expect("the producer was cut and filed");
            let premature = audit.recv_timeout(Duration::from_millis(50));
            let still_running = worker.sample().is_live();
            sink.send(b'G').expect("release stderr");
            assert!(
                matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
                "audit settled before stderr delivery: {premature:?}"
            );
            assert!(still_running, "worker ended before stderr delivery");

            let (trail, worker_bytes) = audit
                .recv_timeout(WAIT)
                .expect("audit must settle with the duplicate still open");
            let [
                Observation {
                    what: Observed::Command(recorded),
                    ..
                },
            ] = trail.as_slice()
            else {
                panic!("expected exactly one command observation: {trail:?}");
            };
            assert_eq!(recorded.stdout.as_slice(), b"cut");
            assert_eq!(recorded.stderr.as_slice(), PREFIX);
            assert_eq!(recorded.stderr_total.0, PREFIX.len() as u64);
            await_handle(&worker, "await", &mut shell).expect("await the cut pipeline");
            shell.write_stdout(b"DONE\n").expect("report completion");
            assert_eq!(transcript.take().bytes, b"first\nsuffix\nDONE\n");

            producer.release_line().expect("ask the holder to write");
            producer
                .expect(b'H')
                .expect("the duplicate writer must find its reader closed");
            assert!(worker_bytes.peek().bytes.is_empty(), "written after await");
            assert_eq!(worker_bytes.take().total, PREFIX.len() as u64);
            assert!(
                transcript.peek().bytes.is_empty(),
                "output arrived after DONE"
            );
        }
    );
}

// ── Standalone external commands ─────────────────────────────────────

#[cfg(unix)]
fn lone_shell(scope: &Scope) -> Shell {
    let mut shell = crate::test_helper::core_shell();
    shell.control_mut().scope = scope.clone();
    shell
}

/// How a command in ral's own group ends, dead of SIGINT, with a Ctrl-C before
/// or after its line's scope was made.
#[cfg(unix)]
fn interrupted_in_rals_group(before: bool) -> Settled<()> {
    if before {
        crate::process::Ambient::Interrupt.raise();
    }
    let scope = crate::process::until_a_signal();
    let mooring = Mooring::adrift();
    let mut shell = lone_shell(&scope);
    shell.local.interactive = true;
    let placement = Placement::command(shell.target_group(&mooring));
    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", "kill -INT $$"]);
    let spawned = launch.spawn(placement, &scope).expect("spawn");
    if !before {
        crate::process::Ambient::Interrupt.raise();
    }
    Started {
        shown: "sh".into(),
        spawned,
        denials: None,
        drains: Drains::default(),
    }
    .collect(&shell)
}

#[cfg(unix)]
#[test]
fn a_key_to_rals_group_stops_its_command() {
    crate::isolated!(a_key_to_rals_group_stops_its_command, || {
        let pressed = interrupted_in_rals_group(false);
        assert!(
            matches!(&pressed, Err(Break::Escape(Escape::Stopped(stop))) if stop.cause == CancelCause::Interrupted),
            "{pressed:?}"
        );
        let stale = interrupted_in_rals_group(true);
        assert!(matches!(&stale, Err(Break::Error(_))), "{stale:?}");
    });
}

fn owned(spawned: Spawned<()>) -> Spawned<Group> {
    let Spawned {
        child,
        terminal,
        domain,
        ..
    } = spawned;
    Spawned {
        child,
        group: Group::Owns,
        terminal,
        domain,
    }
}

#[cfg(unix)]
fn spawned(launch: Launch) -> Spawned<Group> {
    owned(
        launch
            .spawn_leader(&SessionScope::default().child())
            .expect("spawn"),
    )
}

/// `script` run by `sh` with its stdout captured, started by `spawn`.
#[cfg(unix)]
fn captured(
    script: &str,
    stdin: StdioSpec,
    scope: &Scope,
    spawn: impl FnOnce(Launch) -> Spawned<Group>,
) -> (Spawned<Group>, Drains) {
    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", script]);
    let (sink, _) = crate::io::new_buffer();
    let drains = Connection::new(&Source::Empty, &sink, &Sink::Stderr)
        .expect("connection")
        .install(&mut launch)
        .start(scope)
        .expect("drain threads");
    launch.stdin(stdin);
    (spawn(launch), drains)
}

/// [`captured`], where a descendant holds stdout until its checkpoint closes
/// and the parent then runs `ending`.
#[cfg(unix)]
fn captured_descendant(
    ending: &str,
    scope: &Scope,
    spawn: impl FnOnce(Launch) -> Spawned<Group>,
) -> (
    Spawned<Group>,
    Drains,
    crate::test_helper::terminal::Checkpoint,
) {
    let (observer, descendant) = crate::test_helper::terminal::checkpoints().expect("descendant");
    let script = format!("set -e; exec 3<&0; (printf R >&3; IFS= read -r release <&3) & {ending}");
    let stdin = StdioSpec::from_owned(std::os::fd::OwnedFd::from(descendant));
    let (spawned, drains) = captured(&script, stdin, scope, spawn);
    (spawned, drains, observer)
}

/// Unconfined launches claim no sandbox denial records.
fn unconfined(spawned: Spawned<Group>, name: &str, drains: Drains) -> Started {
    Started {
        shown: name.into(),
        spawned,
        denials: None,
        drains,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_lone_wrapped_commands_payload_group_is_addressed_once() {
    let sh = |script| {
        let mut launch = Launch::new("/bin/sh");
        launch.args(["-c", script]);
        spawned(launch)
    };
    let (unheard, _) = std::sync::mpsc::channel();
    let payload = sh("exec sleep 30").child;
    let payload = Arc::new(payload.into_watch(unheard, std::convert::identity));
    let mut wrapper = sh("exit 0");
    wrapper.group = Group::Wrapped(GroupHandle::led_by(payload));

    let shell = lone_shell(&SessionScope::default().child());
    let mut lone = CollectState::lone(unconfined(wrapper, "wrapper", Drains::default()), &shell);
    let addresses: Vec<_> = lone.addresses(true).collect();
    assert!(
        matches!(addresses[..], [Address::Group(_)]),
        "{} addresses",
        addresses.len()
    );
    lone.drive();
    assert_eq!(lone.addresses(true).count(), 0, "once filed");
    assert!(lone.settle_lone().is_ok());
}

#[cfg(unix)]
fn test_run(src: &str) -> crate::protocol::Run {
    crate::protocol::Run::captured(src, crate::source::SourceOrigin::named("<test>"))
}

#[cfg(unix)]
#[test]
fn sequential_pipelines_release_every_stage_ticket_before_returning() {
    let mut shell = crate::test_helper::core_shell();
    for _ in 0..2 {
        let src = "/bin/echo hello | !{to-lines !{from-lines}} | !{from-lines}";
        let ending = shell.run(test_run(src)).expect_ran();
        assert!(matches!(ending, End::Ok(_)), "{ending:?}");
        assert_eq!(shell.session.workers.live_workers(), 0);
    }
}

/// The drain join responds to the deadline by killing the group that holds its pipe.
#[cfg(unix)]
#[test]
fn a_descendant_holding_the_pipe_does_not_hold_the_run() {
    for src in [
        "/bin/sh -c 'sleep 30 & exit 0'",
        "^true | /bin/sh -c 'sleep 30 & exit 0'",
    ] {
        let run = crate::protocol::Run {
            wall: Some(Duration::from_millis(100)),
            ..test_run(src)
        };
        let started = Instant::now();
        let ending = crate::test_helper::core_shell().run(run).expect_ran();
        assert!(started.elapsed() < Duration::from_secs(10), "{src}");
        assert_eq!(verdict(&ending), "TimedOut", "{src}");
    }
}

#[cfg(unix)]
#[test]
fn wait_revives_an_ownerless_sigstopped_child() {
    let mut cmd = Launch::new("/bin/sleep");
    cmd.arg("0.05");
    let lone = spawned(cmd);
    unsafe { libc::kill(lone.child.id().cast_signed(), libc::SIGSTOP) };
    let started = Instant::now();
    lone_end(lone, &lone_shell(&SessionScope::default().child()));
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// What `trapper`, collected alone as `spawned` under `own`, hears of `strike`
/// before its run is aborted.
#[cfg(unix)]
fn heard_alone(
    trapper: &Trapper,
    spawned: Spawned<Group>,
    own: &crate::process::ScopeNode,
    expected: usize,
    strike: impl FnOnce(i32) + Send,
) -> Vec<String> {
    let shell = lone_shell(own);
    std::thread::scope(|threads| {
        let heard = threads.spawn(|| {
            strike(trapper.pid());
            let heard = trapper.heard(expected);
            own.cancel(CancelCause::Aborted);
            heard
        });
        let (outcome, _) = lone_end(spawned, &shell);
        assert_eq!(outcome, WaitOutcome::Signaled(Signal::new(libc::SIGKILL)));
        heard.join().expect("striker")
    })
}

/// The member waiter sends grace signals for causes below its stage scope.
/// A cause on the stage scope belongs to the group owner, which cannot reach
/// a child that left.
#[cfg(unix)]
#[test]
fn a_members_waiter_signals_only_what_its_owner_does_not_deliver() {
    let (elsewhere, ..) = owning_pipeline();
    for (left, strike_stage, expected) in [
        (false, false, &["TERM"][..]),
        (false, true, &[]),
        (true, false, &["TERM"]),
        (true, true, &["TERM"]),
    ] {
        let trapper = Trapper::new();
        let mut lone = spawned(trapper.launch());
        let stage = SessionScope::default().child();
        let own = stage.child();
        lone.group = Group::Joins(if left {
            elsewhere.membership(&stage)
        } else {
            // The child's own group stands in for a pipeline's.
            Membership::new(lone.child.leader_group().label(), Scope::clone(&stage))
        });
        let heard = heard_alone(&trapper, lone, &own, expected.len(), |_| {
            let struck = if strike_stage { &stage } else { &own };
            struck.cancel(CancelCause::TimedOut);
        });
        assert_eq!(heard, expected, "left={left} strike_stage={strike_stage}");
    }
}

/// A shell-group child receives terminal Ctrl-C with ral; teardown skips
/// the duplicate interrupt but still sends other owed signals.
#[cfg(unix)]
#[test]
fn a_child_sharing_rals_group_is_sent_no_second_interrupt() {
    for (cause, expected) in [
        (CancelCause::Interrupted, &[][..]),
        (CancelCause::TimedOut, &["TERM"]),
    ] {
        let trapper = Trapper::new();
        let own = SessionScope::default().child();
        let lone = trapper
            .launch()
            .spawn(Placement::Inherit, &own)
            .expect("spawn");
        let heard = heard_alone(&trapper, lone, &own, expected.len(), |_| own.cancel(cause));
        assert_eq!(heard, expected, "{cause:?}");
    }
}

/// A stopped member resumes to hear the grace signal, and dies of the
/// group's kill though its leader is what the collector watches, also where
/// the leader left a pipeline's group.
#[cfg(unix)]
#[test]
fn a_stopped_member_of_a_childs_group_hears_its_grace_signal_and_dies_with_it() {
    let (pipeline, ..) = owning_pipeline();
    for left in [false, true] {
        let trapper = Trapper::new();
        let leader = "trap : TERM; /bin/sh -c \"$1\" & while :; do sleep 0.02; done";
        let mut cmd = Launch::new("/bin/sh");
        cmd.args(["-c", leader, "sh", &trapper.script()]);
        let own = SessionScope::default().child();
        let mut lone = spawned(cmd);
        if left {
            lone.group = Group::Joins(pipeline.membership(&SessionScope::default().child()));
        }
        let heard = heard_alone(&trapper, lone, &own, 1, |member| {
            unsafe { libc::kill(member, libc::SIGSTOP) };
            own.cancel(CancelCause::TimedOut);
        });
        assert_eq!(heard, ["TERM"], "left={left}");
        assert_dies(trapper.pid());
    }
}

/// On drop, a PID kill can leave a descendant holding the pipe; pumps detach.
#[cfg(unix)]
#[test]
fn a_dropped_lone_collector_never_joins_its_pumps() {
    let scope = SessionScope::default().child();
    let shell = lone_shell(&scope);
    let (lone, drains, mut survivor) = captured_descendant("exec sleep 30", &scope, |launch| {
        launch.spawn(Placement::Inherit, &scope).expect("spawn")
    });
    let collect = CollectState::lone(unconfined(lone, "sh", drains), &shell);
    survivor.expect(b'R').expect("the descendant holds stdout");
    let started = Instant::now();
    drop(collect);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// An `exit` in a stage puts no cause on the scope, yet its teardown is over.
#[cfg(unix)]
#[test]
fn a_teardown_waits_for_no_descendant_that_holds_a_pipe() {
    let scope = SessionScope::default().child();
    let (mut lone, drains, mut holder) = captured_descendant("exit 0", &scope, |launch| {
        launch.spawn(Placement::Inherit, &scope).expect("spawn")
    });
    holder.expect(b'R').expect("the descendant holds stdout");
    lone.child.reap().expect("reap");
    let window = Window {
        teardown: Some(CancelCause::Cancelled),
        ..window(&scope)
    };
    std::thread::scope(|threads| {
        let settled = threads.spawn(|| drained(None, drains, None, window));
        let done = || settled.is_finished().then_some(());
        let done = eventually(Duration::from_secs(5), done);
        drop(holder);
        assert!(done.is_some(), "the drain waited for the descendant");
    });
}

/// Keep a standalone leader unreaped while settlement can still signal its group.
#[cfg(unix)]
#[test]
fn a_lone_leader_is_reaped_only_once_settled() {
    let mut cmd = Launch::new("/bin/sh");
    cmd.args(["-c", "exit 3"]);
    let lone = spawned(cmd);
    let pid = lone.child.id().cast_signed();
    let alive = || unsafe { libc::kill(pid, 0) } == 0;

    let shell = lone_shell(&SessionScope::default().child());
    let mut collect = CollectState::lone(unconfined(lone, "sh", Drains::default()), &shell);
    collect.drive();
    assert!(alive(), "the filed leader must still be a zombie");
    let settled = collect.settle_lone();
    assert!(matches!(settled, Err(Break::Error(_))), "{settled:?}");
    assert!(!alive(), "a settled leader must be reaped");
}

/// The terminal cancellation lets the drain join kill the remaining pipe holder.
#[cfg(unix)]
#[test]
fn a_lone_foreground_childs_terminal_cancellation_precedes_drain_joins() {
    crate::isolated!(
        a_lone_foreground_childs_terminal_cancellation_precedes_drain_joins,
        || {
            let frame = SessionScope::default().child();
            let shell = lone_shell(&frame);
            let (mut lone, drains, mut descendant) =
                captured_descendant("kill -INT $$", &frame, spawned);
            lone.terminal = assumed_terminal(stand_in(), &frame);
            let mut collect = CollectState::lone(unconfined(lone, "sh", drains), &shell);
            descendant.expect(b'R').expect("descendant holds stdout");
            let started = Instant::now();
            collect.drive();
            let settled = collect.settle_lone();
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(frame.cause(), Some(CancelCause::Interrupted));
            let settled = settled.map(|()| Value::UNIT);
            assert_eq!(told(settled), "Interrupted, named");
        }
    );
}

/// A key ends what a lone command left in its group only if it ended the command.
#[cfg(unix)]
#[test]
fn a_key_that_ends_a_lone_command_ends_its_group() {
    crate::isolated!(a_key_that_ends_a_lone_command_ends_its_group, || {
        for (then, stopped) in [
            ("kill -INT $$", true),
            ("trap 'exit 0' INT; kill -INT $$", false),
            ("trap 'exit 130' INT; kill -INT $$", false),
        ] {
            let frame = SessionScope::default().child();
            let (child, left) = spawn_stage_with_grandchild(Placement::NewSession, then);
            let lone = Spawned {
                child,
                group: Group::Owns,
                domain: None,
                terminal: assumed_terminal(stand_in(), &frame),
            };
            let settled = unconfined(lone, "sh", Drains::default()).collect(&lone_shell(&frame));
            assert_eq!(frame.is_cancelled(), stopped, "{then}: {settled:?}");
            if stopped {
                assert_dies(left);
            } else {
                let spared = unsafe { libc::kill(left, libc::SIGKILL) } == 0;
                assert!(spared, "{then}");
            }
        }
    });
}

/// A terminal interrupt after reclamation ends the remaining pipe holder.
#[cfg(unix)]
#[test]
fn a_pipelines_terminal_returns_before_its_pumps_are_joined() {
    use crate::test_helper::terminal::{Mode, assert_modes, isolated};
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    isolated(
        "shell::exec::pipeline::collect::tests::a_pipelines_terminal_returns_before_its_pumps_are_joined",
        Mode::Controlling,
        |pty| {
            let frame = SessionScope::default().child();
            let shell = lone_shell(&frame);
            let (mut group, mut collect, tx) = owning_pipeline();
            collect.scope = Scope::clone(&frame);
            let before = tcgetattr(pty.slave()).expect("initial modes");
            collect.terminal = assumed_terminal(pty.slave().try_clone().unwrap(), &frame);
            let mut changed = before.clone();
            changed.local_modes.toggle(LocalModes::ECHO);
            tcsetattr(pty.slave(), OptionalActions::Now, &changed).expect("change modes");

            let placement = joining(&group);
            let (Spawned { child, .. }, drains, mut descendant) =
                captured_descendant("exit 0", &frame, |launch| {
                    launch.spawn(placement, &frame).expect("spawn")
                });
            let sender = StageSender { ix: 0, tx };
            let stage = LiveExternal {
                watch: sender.watch(child),
                payload: None,
                terminal: TerminalGuard::default(),
                run_output: false,
                end: ExternalEnd {
                    drains,
                    ..ExternalEnd::bare()
                },
            };
            collect.push(StageHandle::new(StageKind::External(stage), None, sender));
            descendant.expect(b'R').expect("descendant holds stdout");
            collect.drive();
            collect.vacate();
            assert_modes(&tcgetattr(pty.slave()).expect("restored modes"), &before);

            let started = Instant::now();
            frame.cancel(CancelCause::Interrupted);
            group.end_anchor();
            for end in std::mem::take(&mut collect.observed).into_iter().flatten() {
                end.settle(&shell, collect.window());
            }
            assert!(started.elapsed() < Duration::from_secs(2));
        },
    );
}

/// What a wrapped command leaves in its group ends with it, unless a guest's
/// domain holds it for the session to adopt.
#[cfg(target_os = "linux")]
#[test]
fn what_a_wrapped_command_left_ends_with_it_unless_a_domain_holds_it() {
    let sh = |script| {
        let mut launch = Launch::new("/bin/sh");
        launch.args(["-c", script]);
        spawned(launch).child
    };
    let root = tempfile::tempdir().unwrap();
    let session = Session::stand_in(root.path());
    for (domain, ending) in [
        (None, libc::SIGKILL),
        (Some(session.stand_in_leaf()), libc::SIGTERM),
    ] {
        let (heard, ended) = std::sync::mpsc::channel();
        let left = sh("exec sleep 30").into_watch(heard, std::convert::identity);
        let payload = GroupHandle::led_by(Arc::new(left));
        let (mut collect, tx) = CollectState::for_step_test();
        let sender = StageSender { ix: 0, tx };
        let stage = LiveExternal {
            watch: sender.watch(sh("exit 0")),
            payload: Some(payload.clone()),
            terminal: TerminalGuard::default(),
            run_output: false,
            end: ExternalEnd {
                domain,
                ..ExternalEnd::bare()
            },
        };
        collect.push(StageHandle::new(StageKind::External(stage), None, sender));
        collect.drive();
        // One already killed reports the kill all the same.
        payload.signal(Signal::new(libc::SIGTERM));
        let ended = ended.recv_timeout(Duration::from_secs(5));
        assert_eq!(ended, Ok(WaitOutcome::Signaled(Signal::new(ending))));
    }
}

/// The fork-brake hint for exit 128 needs the child's confinement evidence,
/// both standalone and in a pipeline.
#[cfg(target_os = "macos")]
#[test]
fn an_external_is_hinted_only_with_its_confinement_evidence() {
    let start = |confined: bool| {
        let mut cmd = crate::process::Launch::new("/bin/sh");
        cmd.args(["-c", "exit 128"]);
        let begun = crate::authority::sandbox::Denials::begin();
        let spawned = spawned(cmd);
        let denials = confined.then(|| begun(&spawned));
        (spawned, denials)
    };
    let error = |end: End| match end {
        End::Err(error) => error,
        other => panic!("an exit 128 is the command's error: {other:?}"),
    };
    let braked = crate::process::limits::failure_hint(128).expect("the fork-brake hint");
    for confined in [false, true] {
        let hint = confined.then_some(braked.as_str());

        let (spawned, denials) = start(confined);
        let started = Started {
            shown: "sh".into(),
            spawned,
            denials,
            drains: Drains::default(),
        };
        let scope = SessionScope::default().child();
        let shell = lone_shell(&scope);
        let mut lone = CollectState::lone(started, &shell);
        lone.drive();
        let Err(Break::Error(alone)) = lone.settle_lone() else {
            panic!("a lone exit 128 is the command's error");
        };
        assert_eq!(
            alone.hints().first().map(|h| &**h),
            hint,
            "alone, {confined}"
        );

        let (mut spawned, denials) = start(confined);
        let code = spawned.child.reap().expect("reap the stage").code();
        let stage = StageEnd::External {
            end: ExternalEnd {
                name: "sh".into(),
                frame: Some(Box::new(stage_frame(&shell, CommandRecord::silent()))),
                denials,
                ..ExternalEnd::bare()
            },
            outcome: WaitOutcome::Exited(code.expect("the stage exits")),
            sent: None,
            abandoned: false,
        };
        let staged = error(stage.settle(&shell, window(&scope)).end);
        assert_eq!(
            staged.hints().first().map(|h| &**h),
            hint,
            "staged, {confined}"
        );
    }
}

/// PID targets cannot receive console grace signals and are killed directly.
#[cfg(windows)]
#[test]
fn a_pid_no_event_reaches_is_killed_without_a_grace() {
    let (mut state, tx) = CollectState::for_step_test();
    let child = std::process::Command::new("ping.exe")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("spawn ping.exe");
    state.push(StageHandle::for_test(
        StageSender { ix: 0, tx },
        crate::process::ChildHandle::from_std(child),
    ));

    let t0 = Instant::now();
    state.cancel_all(CancelCause::TimedOut);

    assert!(
        t0.elapsed() < crate::process::TEARDOWN_GRACE,
        "{:?}",
        t0.elapsed()
    );
}

#[cfg(windows)]
#[test]
fn a_lone_externals_windows_job_is_drained() {
    let shell = crate::test_helper::core_shell();
    let cmd =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"))
            .join("System32")
            .join("cmd.exe");
    let mut launch = crate::process::Launch::new(cmd);
    launch.args(["/c", "exit 0"]);
    let lone = owned(
        launch
            .spawn_leader(&shell.dynamic.control.scope)
            .expect("spawn cmd.exe"),
    );
    assert!(
        lone.child.group().is_some(),
        "a leader's spawn registers its Job"
    );

    let settled = unconfined(lone, "cmd", Drains::default()).collect(&shell);

    assert!(settled.is_ok(), "{settled:?}");
}
