use super::super::super::record::CommandRecord;
use super::super::group::PipelineGroup;
use super::*;
use crate::fact::FailureCode as _;
use crate::io::child::Drains;
#[cfg(unix)]
use crate::io::{Sink, Source, child::Connection};
#[cfg(unix)]
use crate::process::Membership;
use crate::process::{Scope, SessionScope};
use crate::shell::runtime::{Error, Escape, Observed, Stop};
use crate::source::{FileId, Span};
use std::num::NonZeroU8;
use std::time::Duration;

#[cfg(unix)]
fn joining(group: &PipelineGroup) -> crate::process::Placement {
    crate::process::Placement::Join(
        group.membership(&Scope::clone(&SessionScope::default().child())),
    )
}

/// Terminal capture requires an isolated helper.
#[cfg(unix)]
fn assumed_terminal(home: &crate::process::ScopeNode) -> TerminalGuard {
    let lease = crate::process::TerminalLease::mint_at_startup(true).expect("lease");
    let permit = crate::process::TerminalAccess::Leased
        .reach(Some(&lease), home, true)
        .expect("permit");
    crate::process::TerminalSnapshot::capture(permit).assumed()
}

fn stage_frame(shell: &Shell, record: CommandRecord) -> StageFrame {
    StageFrame {
        provenance: shell.local.audit.call_site().clone(),
        record,
    }
}

fn window(scope: &Scope) -> Window<'_> {
    Window {
        scope,
        owned: None,
        teardown: None,
    }
}

fn nz(n: u8) -> NonZeroU8 {
    NonZeroU8::new(n).unwrap()
}

fn failure(error: Error) -> StageObservation {
    StageObservation {
        end: End::Err(error),
        audit: Vec::new(),
    }
}

fn error_break(status: u8) -> Break {
    Error::new(crate::fact::Reason::process(
        "tool",
        crate::fact::Failure::Exited(i32::from(status)),
    ))
    .into()
}

fn stopped(cause: CancelCause) -> Break {
    Break::stopped(cause, None)
}

fn stopped_at(cause: CancelCause, at: u32) -> Break {
    Break::Escape(Escape::Stopped(Stop {
        cause,
        owner: None,
        at: Some(crate::shell::runtime::Provenance::live(
            "pipeline",
            Span::new(FileId::DUMMY, at, at),
        )),
    }))
}

fn cut(stage: &ScopeId) -> Break {
    Break::stopped(CancelCause::ReaderGone, Some(stage.clone()))
}

fn stop_of(br: &Break) -> Option<(CancelCause, Option<u32>)> {
    match br {
        Break::Escape(Escape::Stopped(Stop { cause, at, .. })) => Some((
            *cause,
            at.as_ref()
                .and_then(crate::shell::runtime::Provenance::span)
                .map(|s| s.start),
        )),
        _ => None,
    }
}

fn is_error(br: &Break, code: u8) -> bool {
    matches!(br, Break::Error(e) if e.failure_code().get() == code)
}

/// `Error < Exit < Stopped`, with stops ordered by cause and ties by launch
/// order. A stage's own reader-gone stop is consumed.
#[test]
fn breaks_join_by_rank_earlier_stage_breaking_ties() {
    match stronger(error_break(7), error_break(9)) {
        Break::Error(error) => assert_eq!(error.failure_code(), nz(7)),
        Break::Escape(_) => panic!("an error must not displace an earlier error"),
    }
    assert!(matches!(
        stronger(
            Break::Escape(Escape::Exit(1)),
            Break::Escape(Escape::Exit(2))
        ),
        Break::Escape(Escape::Exit(1))
    ));
    assert!(matches!(
        stronger(error_break(7), Break::Escape(Escape::Exit(3))),
        Break::Escape(Escape::Exit(3))
    ));
    assert!(matches!(
        stronger(Break::Escape(Escape::Exit(3)), error_break(7)),
        Break::Escape(Escape::Exit(3))
    ));
    let (interrupted, timed_out) = (CancelCause::Interrupted, CancelCause::TimedOut);
    let exit = || Break::Escape(Escape::Exit(1));
    assert_eq!(
        stop_of(&stronger(exit(), stopped(interrupted))),
        Some((interrupted, None))
    );
    assert_eq!(
        stop_of(&stronger(stopped(interrupted), exit())),
        Some((interrupted, None))
    );
    assert_eq!(
        stop_of(&stronger(stopped(interrupted), stopped(timed_out))),
        Some((timed_out, None))
    );
    assert_eq!(
        stop_of(&stronger(
            stopped_at(interrupted, 1),
            stopped_at(interrupted, 2)
        )),
        Some((interrupted, Some(1))),
        "equal stops keep the earlier"
    );
    let root = SessionScope::default().child();
    assert!(is_error(&stronger(cut(&root.id()), error_break(7)), 7));
    assert!(is_error(&stronger(error_break(7), cut(&root.id())), 7));
    assert!(matches!(
        stronger(cut(&root.id()), Break::Escape(Escape::Exit(1))),
        Break::Escape(Escape::Exit(1))
    ));
    assert_eq!(
        stop_of(&stronger(stopped(CancelCause::ReaderGone), error_break(7))),
        Some((CancelCause::ReaderGone, None)),
        "the closed-stdout stop is a stop"
    );
}

fn owning_pipeline(
    shell: &Shell,
    mooring: &Mooring,
) -> (PipelineGroup, CollectState, Sender<Event>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let (group, _) = PipelineGroup::prepare(tx.clone(), None).expect("anchor spawns");
    let collect = CollectState::new(
        rx,
        group.group(),
        group.owned(),
        TerminalGuard::default(),
        shell.scope.clone(),
        mooring.cleanup_grace,
    );
    (group, collect, tx)
}

#[test]
fn drive_folds_two_settling_stages_to_done() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (group, mut collect, tx) = owning_pipeline(&shell, &mooring);

    for (ix, code) in [0, 1].into_iter().enumerate() {
        let slot = Slot { ix, tx: tx.clone() };
        collect.push(StageHandle::for_test(slot, spawn_exiting(code)));
    }
    drop(tx);

    collect.drive();
    match collect.fold(&mooring, &mut shell) {
        Err(Break::Error(_)) => {}
        other => panic!("expected the final stage's exit to fold in, got {other:?}"),
    }
    drop(group);
}

/// Platform shell for producing a child with a specified exit status.
#[cfg(unix)]
const EXIT_SHELL: (&str, &str) = ("/bin/sh", "-c");
#[cfg(windows)]
const EXIT_SHELL: (&str, &str) = ("cmd.exe", "/c");

fn spawn_exiting(code: u8) -> crate::process::ChildHandle {
    let (shell, flag) = EXIT_SHELL;
    let child = std::process::Command::new(shell)
        .args([flag, &format!("exit {code}")])
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {shell}: {e}"));
    crate::process::ChildHandle::from_std(child)
}

/// Read the grandchild's PID from the stage's stdout. If `wait_on_child`
/// is false, the stage exits while the grandchild remains in the group.
#[cfg(unix)]
fn spawn_stage_with_grandchild(
    group: &PipelineGroup,
    wait_on_child: bool,
) -> (crate::process::ChildHandle, i32) {
    use std::io::Read;
    let script = if wait_on_child {
        "sleep 30 & echo $!; wait"
    } else {
        "sleep 30 & echo $!"
    };
    let mut launch = crate::process::Launch::new("/bin/sh");
    launch.args(["-c", script]);
    launch.stdout(crate::process::StdioSpec::Piped);
    let mut child = launch
        .spawn(joining(group), &SessionScope::default().child())
        .expect("spawn /bin/sh under the group's pgid")
        .child;
    let mut stdout = child.take_stdout().expect("stdout piped");
    let mut pid_line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stdout
            .read_exact(&mut byte)
            .expect("read the grandchild pid");
        if byte[0] == b'\n' {
            break;
        }
        pid_line.push(byte[0]);
    }
    let pid: i32 = String::from_utf8(pid_line)
        .expect("ascii pid")
        .trim()
        .parse()
        .expect("a pid");
    (child, pid)
}

#[cfg(unix)]
fn assert_dead_within_2s(pid: i32) {
    let dead = crate::test_helper::eventually(std::time::Duration::from_secs(2), || {
        (unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
        .then_some(())
    });
    if dead.is_none() {
        unsafe { libc::kill(pid, libc::SIGKILL) };
        panic!("grandchild pid {pid} outlived the collector's forced end");
    }
}

/// The grandchild distinguishes a group kill from a stage PID kill.
#[cfg(unix)]
#[test]
fn a_collector_dropped_short_of_observation_kills_the_group() {
    let shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (group, mut collect, tx) = owning_pipeline(&shell, &mooring);
    let (child, pid) = spawn_stage_with_grandchild(&group, true);

    collect.push(StageHandle::for_test(Slot { ix: 0, tx }, child));
    drop(collect);

    assert_dead_within_2s(pid);
    drop(group);
}

/// Ordinary settlement leaves an outliving group member running.
#[cfg(unix)]
#[test]
fn a_collector_that_observed_every_stage_kills_nothing() {
    let shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (group, mut collect, tx) = owning_pipeline(&shell, &mooring);
    let (child, pid) = spawn_stage_with_grandchild(&group, false);

    collect.push(StageHandle::for_test(Slot { ix: 0, tx }, child));
    collect.drive();
    drop(collect);

    assert!(
        unsafe { libc::kill(pid, 0) } == 0,
        "the orphaned grandchild must survive the collector's ordinary end"
    );
    unsafe { libc::kill(pid, libc::SIGKILL) };
    drop(group);
}

/// A joining collector kills by PID without killing the enclosing group.
#[cfg(unix)]
#[test]
fn a_joining_collector_cancel_all_kills_its_externals_and_returns() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (owner, _) =
        PipelineGroup::prepare(std::sync::mpsc::channel().0, None).expect("anchor spawns");
    let joiner =
        PipelineGroup::joining(owner.membership(&crate::process::SessionScope::default().child()));

    let mut launch = crate::process::Launch::new("/bin/sh");
    launch.args(["-c", "sleep 30"]);
    let child = launch
        .spawn(joining(&owner), &SessionScope::default().child())
        .expect("spawn /bin/sh under the owner's pgid")
        .child;

    let (tx, rx) = std::sync::mpsc::channel();
    let mut collect = CollectState::new(
        rx,
        joiner.group(),
        joiner.owned(),
        TerminalGuard::default(),
        Scope::clone(&SessionScope::default().child()),
        Duration::ZERO,
    );
    collect.push(StageHandle::for_test(
        Slot {
            ix: 0,
            tx: tx.clone(),
        },
        child,
    ));
    drop(tx);

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            collect.cancel_all(CancelCause::TimedOut);
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("cancel_all must not hang on a joining group's own external");
    });

    assert!(
        matches!(
            collect.fold(&mooring, &mut shell),
            Err(Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::TimedOut,
                ..
            })))
        ),
        "a torn-down stage must fold in the teardown's stop, not a quiet ok"
    );
    drop(owner);
}

// ── Collector transitions ──────────────────────────────────────────────

fn state_with(n: usize) -> CollectState {
    let (mut state, tx) = CollectState::for_step_test();
    for ix in 0..n {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn a fake stage's child");
        let _ = child.kill();
        let slot = Slot { ix, tx: tx.clone() };
        state.push(StageHandle::fake_external_for_step_test(slot, child));
    }
    state
}

fn threads_with(n: usize) -> (CollectState, Vec<Scope>, Sender<Event>) {
    let (mut state, tx) = CollectState::for_step_test();
    let scopes = (0..n)
        .map(|ix| {
            let (handle, scope) =
                StageHandle::fake_thread_for_step_test(Slot { ix, tx: tx.clone() });
            state.push(handle);
            scope
        })
        .collect();
    (state, scopes, tx)
}

fn halted(br: Break) -> StageObservation {
    StageObservation {
        end: End::settled(Err(br)),
        audit: Vec::new(),
    }
}

fn panicked(text: &str) -> StageObservation {
    StageObservation {
        end: End::Panic(text.to_string()),
        audit: Vec::new(),
    }
}

/// Send each event `after` its millisecond offset from now, from a helper thread.
fn sending(tx: &Sender<Event>, events: Vec<(u64, Event)>) -> std::thread::JoinHandle<()> {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        for (ms, ev) in events {
            std::thread::sleep(
                (t0 + Duration::from_millis(ms)).saturating_duration_since(Instant::now()),
            );
            let _ = tx.send(ev);
        }
    })
}

fn returned(ix: usize, obs: StageObservation) -> Event {
    Event::Returned(ix, obs)
}

fn fold_of(state: CollectState) -> Settled<Value> {
    let mut shell = crate::test_helper::core_shell();
    state.fold(&Mooring::adrift(), &mut shell)
}

fn sent_to(state: &CollectState, ix: usize) -> Option<CancelCause> {
    state.stages[ix].as_ref().expect("a live stage").sent
}

#[test]
fn settling_a_stage_arms_its_still_running_writers_edge_but_spares_a_finished_one() {
    let abandoned = |s: &CollectState| s.abandoned().collect::<Vec<_>>();
    let mut state = state_with(4);
    // The final stage has no downstream reader or pipe.
    assert_eq!(abandoned(&state), [3]);
    // Stage 0 has no upstream writer.
    assert_eq!(
        step(&mut state, Event::Ended(0, WaitOutcome::Exited(0))),
        None
    );
    assert!(
        state.live(),
        "one of four stages settling must not end the pipeline"
    );
    // Stage 1's writer has already settled.
    let _ = step(&mut state, Event::Ended(1, WaitOutcome::Exited(0)));
    assert_eq!(
        abandoned(&state),
        [3],
        "a writer that already settled must keep its outcome, not be armed against"
    );
    // Stage 3's writer is still live, so arm its edge.
    let _ = step(&mut state, Event::Ended(3, WaitOutcome::Exited(0)));
    assert_eq!(abandoned(&state), [2]);
    assert!(
        state.live(),
        "an unobserved writer means the pipeline is not done"
    );
    let _ = step(&mut state, Event::Ended(2, WaitOutcome::Exited(0)));
    assert!(
        !state.live(),
        "the last stage settling must end the pipeline"
    );
}

#[test]
fn a_write_to_a_dead_edge_kills_its_writer() {
    let mut state = state_with(2);
    assert_eq!(
        step(&mut state, Event::Wrote(0)),
        Some(Effect::KillStage(0))
    );
    state.run(Effect::KillStage(0));
    assert_eq!(sent_to(&state, 0), Some(CancelCause::ReaderGone));
}

#[test]
fn a_write_heard_after_its_writer_was_filed_is_ignored() {
    let mut state = state_with(2);
    let _ = step(&mut state, Event::Ended(0, WaitOutcome::Exited(3)));
    assert_eq!(
        step(&mut state, Event::Wrote(0)),
        None,
        "a filed stage must not be cut"
    );
}

/// A terminal report updates the scope; the next receive reads cancellation.
#[cfg(unix)]
#[test]
fn a_heard_key_strikes_the_node_and_tears_nothing_down() {
    crate::test_helper::subprocess::isolated(
        "shell::exec::pipeline::collect::tests::a_heard_key_strikes_the_node_and_tears_nothing_down",
        || {
            let frame = crate::process::SessionScope::new().child();
            let mut state = state_with(1);
            state.terminal = assumed_terminal(&frame);
            let heard = |n| Event::Heard(crate::process::Signal::new(n));
            assert_eq!(step(&mut state, heard(libc::SIGTERM)), None);
            assert_eq!(frame.cause(), None);
            assert_eq!(step(&mut state, heard(libc::SIGINT)), None);
            assert_eq!(frame.cause(), Some(CancelCause::Interrupted));
        },
    );
}

#[test]
fn a_settled_stage_records_one_command_only_if_it_was_listened_to() {
    let shell = crate::test_helper::core_shell();
    let settle = |record| {
        StageEnd::External {
            end: ExternalEnd {
                domain: None,
                drains: Drains::default(),
                name: "ls".to_string(),
                frame: Some(Box::new(stage_frame(&shell, record))),
                denials: None,
            },
            outcome: WaitOutcome::Exited(3),
            sent: None,
        }
        .settle(&shell, window(&SessionScope::default().child()))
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

/// SIGINT is a terminal stop only when the scope carries that cancellation.
#[cfg(unix)]
#[test]
fn a_stage_dead_of_the_key_is_cancelled_only_if_it_was_pressed() {
    let shell = crate::test_helper::core_shell();
    let end = || StageEnd::External {
        end: ExternalEnd {
            domain: None,
            drains: Drains::default(),
            name: "sleep".to_string(),
            frame: Some(Box::new(stage_frame(&shell, CommandRecord::silent()))),
            denials: None,
        },
        outcome: WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGINT)),
        sent: None,
    };
    let settled = |scope: &Scope| end().settle(&shell, window(scope)).end.into_settled();
    let pressed = SessionScope::default().child();
    pressed.cancel(CancelCause::Interrupted);
    match settled(&pressed) {
        Err(Break::Escape(Escape::Stopped(Stop { cause, .. }))) => {
            assert_eq!(cause, CancelCause::Interrupted);
        }
        other => panic!("expected the key's stop, got {other:?}"),
    }
    match settled(&SessionScope::default().child()) {
        Err(Break::Error(e)) => assert!(
            matches!(
                e.reason.failure(),
                Some(crate::fact::Failure::Signaled(libc::SIGINT))
            ),
            "{e:?}"
        ),
        other => panic!("expected the stage's own signal death, got {other:?}"),
    }
}

/// Teardown reports its cancellation cause after consuming the stage's death.
#[cfg(unix)]
#[test]
fn a_torn_down_externals_death_names_the_cause_it_was_sent() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let mut state = state_with(1);
    state.escalate(CancelCause::Cancelled);
    let _ = step(
        &mut state,
        Event::Ended(
            0,
            WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGTERM)),
        ),
    );

    match state.fold(&mooring, &mut shell) {
        Err(Break::Escape(Escape::Stopped(Stop { cause, .. }))) => {
            assert_eq!(cause, CancelCause::Cancelled, "the cause, not the signal");
        }
        other => panic!("expected the teardown's stop, got {other:?}"),
    }
}

/// Reader-gone bypasses the stage's error handler and is consumed by the collector.
#[cfg(unix)]
#[test]
fn a_try_in_a_stage_cannot_see_its_reader_gone_stop() {
    let src = "let spew = { |n| to-line y\n spew $n }\n\
               !{ try { spew 0 } { |err| fail x } } | /usr/bin/head -n 1";
    let mut shell = crate::test_helper::core_shell();
    let report = shell.run(crate::protocol::Run::captured(
        src,
        crate::source::SourceOrigin::named("<test>"),
    ));
    match report {
        crate::shell::run::RunReport::Ran {
            ending: crate::shell::runtime::End::Ok(_),
            captured,
            ..
        } => {
            let out = captured
                .expect("a captured run returns buffers")
                .stdout
                .bytes;
            assert_eq!(String::from_utf8_lossy(&out).lines().count(), 1, "{out:?}");
        }
        _ => panic!("the handler must never run, so the pipeline settles"),
    }
}

/// SIGKILL is consumed if it matches the cause sent to the stage.
#[cfg(unix)]
#[test]
fn a_stage_kill_is_forgiven_by_sent_and_kept_without_it() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let kill = WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL));

    let mut forgiven = state_with(1);
    forgiven.stages[0]
        .as_mut()
        .expect("a live stage")
        .cancel(CancelCause::ReaderGone);
    let _ = step(&mut forgiven, Event::Ended(0, kill));
    assert!(
        forgiven.fold(&mooring, &mut shell).is_ok(),
        "a reader-gone kill must be forgiven, not folded in as a failure"
    );

    let mut kept = state_with(1);
    let _ = step(&mut kept, Event::Ended(0, kill));
    assert!(
        matches!(kept.fold(&mooring, &mut shell), Err(Break::Error(_))),
        "the very same death, unsent, must be kept as a real failure"
    );

    // An ancestor's reader-gone stop cannot account for this stage's death.
    let mut ancestors = state_with(1);
    let above = SessionScope::default().child();
    ancestors.scope = Scope::clone(&above);
    above.cancel(CancelCause::ReaderGone);
    let _ = step(&mut ancestors, Event::Ended(0, kill));
    match ancestors.fold(&mooring, &mut shell) {
        Err(Break::Error(e)) => assert!(
            matches!(
                e.reason.failure(),
                Some(crate::fact::Failure::Signaled(libc::SIGKILL))
            ),
            "{e:?}"
        ),
        other => panic!("expected `signaled 9`, got {other:?}"),
    }

    // The collector sent this cut and consumes the matching death.
    let mut sent = state_with(1);
    sent.stages[0]
        .as_mut()
        .expect("a live stage")
        .cancel(CancelCause::Cancelled);
    let term = WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGTERM));
    let _ = step(&mut sent, Event::Ended(0, term));
    assert!(
        sent.fold(&mooring, &mut shell).is_ok(),
        "a death by the sent cause is consumed"
    );
}

/// An armed edge does not change a writer's exit if it performs no further write.
#[test]
fn a_thread_writers_honest_exit_survives_its_readers_earlier_end() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (mut state, _scopes, _tx) = threads_with(2);

    let _ = step(&mut state, Event::Returned(1, StageObservation::ok()));
    assert_eq!(
        state.abandoned().collect::<Vec<_>>(),
        [0],
        "the reader settling first must arm its writer's edge"
    );

    let _ = step(
        &mut state,
        Event::Returned(
            0,
            failure(Error::new(crate::fact::Reason::process(
                "tool",
                crate::fact::Failure::Exited(3),
            ))),
        ),
    );

    match state.fold(&mooring, &mut shell) {
        Err(Break::Error(e)) => assert_eq!(e.failure_code(), nz(3)),
        other => panic!("expected the writer's own exit 3 to survive, got {other:?}"),
    }
}

#[test]
fn a_reader_gone_writer_is_forgiven_by_its_name() {
    let (mut state, scopes, _tx) = threads_with(1);
    assert_eq!(sent_to(&state, 0), None, "nothing was sent to this stage");
    let _ = step(&mut state, returned(0, halted(cut(&scopes[0].id()))));
    let folded = fold_of(state);
    assert!(folded.is_ok(), "{folded:?}");
}

#[test]
fn a_foreign_reader_gone_is_forwarded() {
    let (mut state, _scopes, _tx) = threads_with(1);
    let _ = step(
        &mut state,
        returned(0, halted(cut(&SessionScope::default().child().id()))),
    );
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop { cause, .. }))) => {
            assert_eq!(cause, CancelCause::ReaderGone);
        }
        other => panic!("expected the foreign stop, got {other:?}"),
    }
}

/// A stop naming the root is propagated by the stage collector.
#[test]
fn an_armed_stage_that_ends_interrupted_is_kept() {
    let (mut state, _scopes, _tx) = threads_with(1);
    let root = SessionScope::default().child().id();
    let stop = Break::stopped(CancelCause::Interrupted, Some(root));
    let _ = step(&mut state, returned(0, halted(stop)));
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop { cause, .. }))) => {
            assert_eq!(cause, CancelCause::Interrupted);
        }
        other => panic!("expected the stop, got {other:?}"),
    }
}

/// An escaping `exit` tears down siblings whose stops name their own stages.
#[test]
fn an_exit_in_a_stage_tears_the_siblings_down() {
    let (mut state, scopes, tx) = threads_with(2);
    let exit = halted(Break::Escape(Escape::Exit(3)));
    assert_eq!(
        step(&mut state, returned(0, exit)),
        Some(Effect::CancelAll {
            cause: CancelCause::Cancelled
        })
    );
    let sibling = halted(Break::stopped(CancelCause::Cancelled, Some(scopes[1].id())));
    let helper = sending(&tx, vec![(50, returned(1, sibling))]);
    state.cancel_all(CancelCause::Cancelled);
    helper.join().expect("helper");
    assert_eq!(scopes[1].cause(), Some(CancelCause::Cancelled));
    assert!(matches!(
        fold_of(state),
        Err(Break::Escape(Escape::Exit(3)))
    ));
}

#[test]
fn a_closed_stdout_in_a_stage_tears_the_siblings_down() {
    let (mut state, scopes, tx) = threads_with(2);
    assert_eq!(
        step(
            &mut state,
            returned(1, halted(stopped(CancelCause::ReaderGone)))
        ),
        Some(Effect::CancelAll {
            cause: CancelCause::ReaderGone
        })
    );
    let helper = sending(&tx, vec![(50, returned(0, halted(cut(&scopes[0].id()))))]);
    state.cancel_all(CancelCause::ReaderGone);
    helper.join().expect("helper");
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop {
            cause, owner: None, ..
        }))) => {
            assert_eq!(cause, CancelCause::ReaderGone);
        }
        other => panic!("expected the closed-stdout stop, got {other:?}"),
    }
}

/// A consumed stop still abandons the upstream edge.
#[test]
fn a_reader_gone_stop_naming_its_own_stage_tears_nothing_down() {
    let (mut state, scopes, _tx) = threads_with(2);
    assert_eq!(
        step(&mut state, returned(1, halted(cut(&scopes[1].id())))),
        None
    );
    assert_eq!(state.abandoned().collect::<Vec<_>>(), [0]);
}

/// Consuming a stage-owned stop leaves the teardown cause as the verdict.
#[test]
fn a_stop_naming_the_stage_is_consumed_whatever_its_cause() {
    let (mut state, scopes, tx) = threads_with(2);
    let stop = |i: usize| {
        halted(Break::stopped(
            CancelCause::Terminated,
            Some(scopes[i].id()),
        ))
    };
    let helper = sending(
        &tx,
        vec![(50, returned(0, stop(0))), (50, returned(1, stop(1)))],
    );
    state.cancel_all(CancelCause::Terminated);
    helper.join().expect("helper");
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop {
            cause, owner: None, ..
        }))) => {
            assert_eq!(cause, CancelCause::Terminated);
        }
        other => panic!("expected the teardown's own observation, got {other:?}"),
    }
}

#[test]
fn a_stage_panic_tears_the_group_down_and_is_reraised_at_fold() {
    let (mut state, scopes, tx) = threads_with(2);
    assert_eq!(
        step(&mut state, returned(0, panicked("boom"))),
        Some(Effect::CancelAll {
            cause: CancelCause::Aborted
        })
    );
    let helper = sending(&tx, vec![(50, returned(1, StageObservation::ok()))]);
    state.cancel_all(CancelCause::Aborted);
    helper.join().expect("helper");
    assert_eq!(scopes[1].cause(), Some(CancelCause::Aborted));
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fold_of(state)))
        .expect_err("a panic is re-raised at the fold");
    assert_eq!(
        payload.downcast_ref::<String>().map(String::as_str),
        Some("boom")
    );
}

/// Return the write end of an edge whose read end is held by the collector.
fn push_edged_thread(
    state: &mut CollectState,
    tx: &Sender<Event>,
) -> (std::sync::Arc<crate::io::Edge>, os_pipe::PipeWriter) {
    use super::super::route::HeldEdge;
    use super::super::stage::StageKind;
    use super::super::thread::ThreadStage;
    use std::sync::Arc;
    let (r, w) = crate::process::cloexec_pipe().expect("a pipe");
    let edge = crate::io::Edge::new();
    let held = HeldEdge {
        edge: Arc::clone(&edge),
        reader: Arc::new(r),
        listening: std::cell::Cell::default(),
    };
    let slot = Slot {
        ix: state.stages.len(),
        tx: tx.clone(),
    };
    state.push(StageHandle::new(
        StageKind::Thread(ThreadStage::fake().0),
        Some(held),
        slot,
    ));
    (edge, w)
}

#[test]
fn a_sweep_marks_an_abandoned_edge_dead() {
    let (mut state, tx) = CollectState::for_step_test();
    let (edge, _w) = push_edged_thread(&mut state, &tx);
    state.sweep_edges();
    assert!(edge.is_dead());
}

/// Test a partially launched edge: a write larger than the pipe buffer must
/// complete during teardown without cutting the writer.
#[test]
fn a_teardown_reads_an_abandoned_edge_and_cuts_nothing() {
    let (mut state, tx) = CollectState::for_step_test();
    let (edge, w) = push_edged_thread(&mut state, &tx);
    let (done, landed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(std::io::Write::write_all(&mut &w, &vec![0u8; 1 << 20]).is_ok());
    });
    let helper = std::thread::spawn(move || {
        let wrote = landed.recv_timeout(Duration::from_secs(2));
        let _ = tx.send(returned(0, StageObservation::ok()));
        wrote
    });
    state.cancel_all(CancelCause::Interrupted);
    assert_eq!(
        helper.join().expect("helper"),
        Ok(true),
        "the writer blocked on an edge nobody read"
    );
    assert!(!edge.is_dead(), "a teardown marked the edge dead");
}

/// Measure time from cancellation to the external's death. The child traps
/// INT and TERM; a synthetic thread stage keeps cleanup grace active.
#[cfg(unix)]
fn death_during_teardown(cause: CancelCause) -> Duration {
    let (mut state, tx) = CollectState::for_step_test();
    state.cleanup_grace = Duration::from_millis(200);
    let (thread, _scope) = StageHandle::fake_thread_for_step_test(Slot {
        ix: 0,
        tx: tx.clone(),
    });
    state.push(thread);
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "trap '' INT TERM; echo; exec sleep 30"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn the trapper");
    // Wait for the child to install its traps before cancelling.
    let mut ready = [0u8];
    std::io::Read::read_exact(&mut child.stdout.take().expect("piped"), &mut ready)
        .expect("the trapper is ready");
    let pid = i32::try_from(child.id()).expect("a pid");
    state.push(StageHandle::for_test(
        Slot {
            ix: 1,
            tx: tx.clone(),
        },
        crate::process::ChildHandle::from_std(child),
    ));
    let t0 = Instant::now();
    let prober = std::thread::spawn(move || {
        loop {
            if unsafe { libc::kill(pid, 0) } != 0 {
                return t0.elapsed();
            }
            if t0.elapsed() > Duration::from_secs(5) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
                return t0.elapsed();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let helper = sending(&tx, vec![(1500, returned(0, StageObservation::ok()))]);
    state.cancel_all(cause);
    helper.join().expect("helper");
    prober.join().expect("prober")
}

/// Signal grace precedes thread cleanup grace and the final kill.
#[cfg(unix)]
#[test]
fn a_cancel_all_kills_only_after_the_thread_grace() {
    let died_at = death_during_teardown(CancelCause::Interrupted);
    assert!(died_at >= Duration::from_millis(700), "{died_at:?}");
    assert!(died_at < Duration::from_millis(1200), "{died_at:?}");
}

#[cfg(unix)]
#[test]
fn an_abort_grants_no_grace() {
    let died_at = death_during_teardown(CancelCause::Aborted);
    assert!(died_at < crate::process::TEARDOWN_GRACE, "{died_at:?}");
}

#[test]
fn a_panic_mid_teardown_escalates_to_abort() {
    let (mut state, scopes, tx) = threads_with(2);
    state.cleanup_grace = Duration::from_secs(1);
    let helper = sending(
        &tx,
        vec![
            (100, returned(0, panicked("boom"))),
            (200, returned(1, StageObservation::ok())),
        ],
    );
    let t0 = Instant::now();
    state.cancel_all(CancelCause::Interrupted);
    helper.join().expect("helper");
    assert!(
        t0.elapsed() < Duration::from_millis(600),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(scopes[1].cause(), Some(CancelCause::Aborted));
    assert_eq!(scopes[0].cause(), Some(CancelCause::Interrupted));
}

/// Synchronize on the stages' recorded causes: raise after the first cause
/// is written, then report stage endings after the escalation. Bound waits
/// so a missing update fails the test.
#[test]
fn a_stronger_cause_mid_teardown_is_written_on_the_stages() {
    let (mut state, scopes, tx) = threads_with(2);
    let held = SessionScope::default().child();
    state.scope = Scope::clone(&held);
    let survivors = scopes.clone();
    let helper = std::thread::spawn(move || {
        let all_hold = |cause| {
            let by = Instant::now() + Duration::from_secs(5);
            while Instant::now() < by && survivors.iter().any(|s| s.cause() != Some(cause)) {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        all_hold(CancelCause::Interrupted);
        held.cancel(CancelCause::Cancelled);
        all_hold(CancelCause::Cancelled);
        let _ = tx.send(returned(0, StageObservation::ok()));
        let _ = tx.send(returned(1, StageObservation::ok()));
    });
    state.cancel_all(CancelCause::Interrupted);
    helper.join().expect("helper");
    for scope in &scopes {
        assert_eq!(scope.cause(), Some(CancelCause::Cancelled));
    }
}

#[test]
fn a_teardown_is_the_verdict_when_every_stage_survived_it() {
    let (mut state, _scopes, tx) = threads_with(2);
    let helper = sending(
        &tx,
        vec![
            (50, returned(0, StageObservation::ok())),
            (50, returned(1, StageObservation::ok())),
        ],
    );
    state.cancel_all(CancelCause::Terminated);
    helper.join().expect("helper");
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop {
            cause, owner: None, ..
        }))) => {
            assert_eq!(cause, CancelCause::Terminated);
        }
        other => panic!("expected the teardown's stop, got {other:?}"),
    }
}

#[test]
fn a_stage_halt_outranks_the_teardown_at_the_fold() {
    let (mut state, _scopes, tx) = threads_with(2);
    let helper = sending(
        &tx,
        vec![
            (
                50,
                returned(
                    0,
                    failure(Error::new(crate::fact::Reason::process(
                        "tool",
                        crate::fact::Failure::Exited(7),
                    ))),
                ),
            ),
            (50, returned(1, StageObservation::ok())),
        ],
    );
    state.cancel_all(CancelCause::Terminated);
    helper.join().expect("helper");
    assert!(matches!(fold_of(state), Err(Break::Error(e)) if e.failure_code() == nz(7)));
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
fn a_cancelled_scope_is_read_between_slices() {
    let (mut state, _tx) = CollectState::for_step_test();
    let held = SessionScope::default().child();
    state.scope = Scope::clone(&held);
    let striker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        held.cancel(CancelCause::Interrupted);
    });
    let t0 = Instant::now();
    let ev = state.recv(None);
    striker.join().expect("striker");
    assert!(matches!(
        ev,
        Some(Event::Cancelled(CancelCause::Interrupted))
    ));
    assert!(
        t0.elapsed() < crate::test_helper::NEVER_RETURNS,
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn a_spent_deadline_returns_nothing_even_with_an_event_queued() {
    let (state, tx) = CollectState::for_step_test();
    tx.send(Event::Wrote(0)).expect("queue");
    assert!(state.recv(Some(Instant::now())).is_none());
}

/// The collector can kill its anchor during teardown; that event must not
/// turn `Interrupted` into `Terminated`.
#[cfg(unix)]
#[test]
fn an_anchors_death_inside_a_teardown_does_not_escalate() {
    let (mut state, _scopes, tx) = threads_with(2);
    let helper = sending(
        &tx,
        vec![
            (50, Event::AnchorDied),
            (100, returned(0, StageObservation::ok())),
            (100, returned(1, StageObservation::ok())),
        ],
    );
    state.cancel_all(CancelCause::Interrupted);
    helper.join().expect("helper");
    match fold_of(state) {
        Err(Break::Escape(Escape::Stopped(Stop { cause, .. }))) => {
            assert_eq!(cause, CancelCause::Interrupted);
        }
        other => panic!("expected the teardown's stop, got {other:?}"),
    }
}

// ── Stage reporting ────────────────────────────────────────────────────

#[test]
fn a_guard_that_sent_does_not_settle_twice() {
    let (tx, rx) = std::sync::mpsc::channel();
    let guard = SettleOnDrop::new(Slot { ix: 0, tx });
    guard.send(StageObservation::ok());
    assert!(matches!(rx.recv(), Ok(Event::Returned(0, _))));
    // Channel disconnection confirms the guard released its sender.
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn a_guard_dropped_without_a_send_reports_an_unreported_panic() {
    let (tx, rx) = std::sync::mpsc::channel();
    drop(SettleOnDrop::new(Slot { ix: 0, tx }));
    match rx.recv().expect("the guard settles on drop") {
        Event::Returned(0, obs) => assert_unreported(&obs.end),
        _ => panic!("expected Returned(0, _)"),
    }
}

fn assert_unreported(end: &End) {
    match end {
        End::Panic(text) => assert!(text.contains("without reporting"), "{text}"),
        other => panic!("expected the unreported panic, got {other:?}"),
    }
}

/// A producer unwind must unblock the collector and be re-raised at the fold.
#[test]
fn drive_settles_a_stage_whose_producer_unwound() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let (group, mut collect, tx) = owning_pipeline(&shell, &mooring);

    let slot = Slot { ix: 0, tx };
    collect.push(StageHandle::fake_thread_for_step_test(slot.clone()).0);

    let handle = std::thread::spawn(move || {
        let _guard = SettleOnDrop::new(slot);
        panic!("boom");
    });

    collect.drive();
    let _ = handle.join();

    let folded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        collect.fold(&mooring, &mut shell)
    }));
    let payload = folded.expect_err("the fold re-raises an unreported stage");
    assert!(
        crate::shell::runtime::panic_text(payload.as_ref()).contains("without reporting"),
        "the re-raised panic is the unreported one"
    );
    drop(group);
}

// ── Publication after a reader-gone cut ───────────────────────────────────

/// Only the producer reads the checkpoint on fd 3 before G;
/// only its stderr holder reads after S.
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
    if printf late >&2 2>/dev/null; then printf W >&3; else printf H >&3; fi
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
    use crate::process::{Launch, Placement, StdioSpec};
    use std::os::fd::OwnedFd;

    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", CUT_FIXTURE]);
    let drains = Connection::new(&Source::Empty, &shell.io.stdout, &shell.io.stderr)
        .expect("audited stdout and stderr")
        .install(&mut launch)
        .start(stage)
        .expect("start drains");
    launch.stdin(StdioSpec::from_owned(OwnedFd::from(child)));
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
            ..
        })] if *signal == crate::process::Signal::new(libc::SIGKILL)
    ));
    filed
        .send(())
        .expect("report the filed cut before settlement");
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
            shell.io.stdout = output.clone();
            shell.io.stderr = output;

            let work = move |mooring: &Mooring, shell: &mut Shell| {
                let Sink::Buffer(worker_bytes) = shell.io.stderr.clone() else {
                    panic!("spawn must capture worker stderr");
                };
                let watch = Sink::Watch {
                    line: Arc::new(move |line| {
                        if line == b"first" {
                            let mut blocker = blocker.lock_ignore_poison();
                            blocker
                                .send(b'B')
                                .expect("first delivery after audit append");
                            blocker.expect(b'G').expect("release the first delivery");
                        } else {
                            assert_eq!(line, b"suffix");
                        }
                    }),
                    pending: Vec::new(),
                };
                shell.io.stderr = Sink::Tee(Box::new(shell.io.stderr.clone()), Box::new(watch));
                let stage = shell.scope.child();
                let (_reader, writer) = crate::process::cloexec_pipe().expect("stage edge");
                let edge = crate::io::Edge::new();
                edge.mark_dead();
                shell.io.stdout = Sink::Pipe {
                    writer: Arc::new(writer),
                    edge,
                    stage: stage.clone(),
                };

                let trail = shell.local.audit.open(CapturePolicy::Bytes);
                let record = CommandRecord::begun_at(0, "sh", &[], shell);
                let (result, io) = with_audit_capture(shell, |shell| {
                    settle_managed_writer(shell, &stage, child, &filed)
                });
                let Err(Break::Escape(Escape::Stopped(stop))) = &result else {
                    panic!("expected the stage-owned stop, got {result:?}");
                };
                assert_eq!(stop.cause, CancelCause::ReaderGone);
                assert_eq!(stop.owner.as_ref(), Some(&stage.id()));
                record.close(result.as_ref().err(), io, mooring, shell);
                let trail = shell.local.audit.close(trail);
                published
                    .send((trail, worker_bytes))
                    .expect("settled output");
                Ok(Value::UNIT)
            };
            let worker = spawn_child(
                &mooring,
                &mut shell,
                Birth::Spawn { title: Some("cut") },
                work,
            )
            .expect("spawn capture worker");

            sink.expect(b'B')
                .expect("first stderr delivery is blocked after capture");
            producer
                .release_line()
                .expect("queue suffix, then write to the dead edge");
            producer
                .expect(b'S')
                .expect("suffix was queued before the dead stdout write");
            cut.recv_timeout(WAIT)
                .expect("the producer was cut and filed");
            let premature = audit.recv_timeout(Duration::from_millis(200));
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
            assert_eq!(recorded.stderr_total, PREFIX.len() as u64);
            await_handle(&worker, "await", &mut shell).expect("await the cut pipeline");
            shell.write_stdout(b"DONE\n").expect("report completion");
            assert_eq!(transcript.take().bytes, b"first\nsuffix\nDONE\n");

            producer
                .release_line()
                .expect("ask the still-live holder to write again");
            producer
                .expect(b'H')
                .expect("the duplicate writer must find its reader closed");
            assert!(
                worker_bytes.peek().is_empty(),
                "worker buffer mutated after await"
            );
            assert_eq!(worker_bytes.take().total, PREFIX.len() as u64);
            assert!(transcript.peek().is_empty(), "output arrived after DONE");
        }
    );
}

// ── Standalone external commands ───────────────────────────────────────

#[cfg(unix)]
fn lone_shell(scope: &Scope) -> Shell {
    let mut shell = crate::test_helper::core_shell();
    shell.scope = scope.clone();
    shell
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
fn spawned(launch: crate::process::Launch) -> Spawned<Group> {
    owned(
        launch
            .spawn_leader(&SessionScope::default().child())
            .expect("spawn"),
    )
}

/// Start the capture drain under `scope` before spawning the child.
#[cfg(unix)]
fn captured(
    mut launch: crate::process::Launch,
    placement: Option<crate::process::Placement>,
    scope: &Scope,
    stdin: crate::process::StdioSpec,
) -> (Spawned<Group>, Drains) {
    let (sink, _) = crate::io::new_buffer();
    let drains = Connection::new(&Source::Empty, &sink, &Sink::Stderr)
        .expect("connection")
        .install(&mut launch)
        .start(scope)
        .expect("drain threads");
    launch.stdin(stdin);
    let spawned = match placement {
        Some(placement) => launch.spawn(placement, scope).expect("spawn"),
        None => owned(launch.spawn_leader(scope).expect("spawn leader")),
    };
    (spawned, drains)
}

/// A checkpoint-blocked descendant holds stdout after its parent exits.
#[cfg(unix)]
fn captured_descendant(
    placement: Option<crate::process::Placement>,
    scope: &Scope,
    interrupt: bool,
) -> (
    Spawned<Group>,
    Drains,
    crate::test_helper::terminal::Checkpoint,
) {
    let (observer, descendant) = crate::test_helper::terminal::checkpoints().expect("descendant");
    let ending = if interrupt { "kill -INT $$" } else { "exit 0" };
    let mut cmd = crate::process::Launch::new("/bin/sh");
    cmd.args([
        "-c",
        &format!("set -e; exec 3<&0; (printf R >&3; IFS= read -r release <&3) & {ending}"),
    ]);
    let (spawned, drains) = captured(
        cmd,
        placement,
        scope,
        crate::process::StdioSpec::from_owned(std::os::fd::OwnedFd::from(descendant)),
    );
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
    let mut payload = crate::process::Launch::new("/bin/sh");
    payload.args(["-c", "exec sleep 30"]);
    let payload = Arc::new(
        spawned(payload)
            .child
            .into_watch(std::sync::mpsc::channel().0, std::convert::identity),
    );
    let mut wrapper = crate::process::Launch::new("/bin/sh");
    wrapper.args(["-c", "exit 0"]);
    let mut wrapper = spawned(wrapper);
    wrapper.group = Group::Wrapped(GroupHandle::led_by(Arc::clone(&payload)));

    let shell = lone_shell(&SessionScope::default().child());
    let mut lone = CollectState::lone(unconfined(wrapper, "wrapper", Drains::default()), &shell);
    let addresses: Vec<_> = lone.addresses(true).collect();
    assert!(
        matches!(addresses[..], [Address::Group(_)]),
        "{} addresses",
        addresses.len()
    );
    payload.kill();
    lone.drive();
    assert!(lone.settle_lone().is_ok());
}

#[cfg(unix)]
#[test]
fn sequential_pipelines_release_every_stage_ticket_before_returning() {
    let mut shell = crate::test_helper::core_shell();
    let scope = shell.run_cancel_handle();
    for iteration in 0..10 {
        let ending = shell
            .run_under(
                &scope,
                crate::shell::run::RunRequest::from(crate::protocol::Run::captured(
                    "/bin/echo hello | !{to-lines !{from-lines}} | !{from-lines}",
                    crate::source::SourceOrigin::named("<test>"),
                )),
            )
            .expect_ran();
        assert!(
            matches!(ending, End::Ok(_)),
            "pipeline {iteration} failed: {ending:?}"
        );
        assert_eq!(
            shell.session.workers.live_workers(),
            0,
            "pipeline {iteration} returned with live stage threads"
        );
    }
}

/// The lines a trapper appended to `hits`, one per signal it heard.
#[cfg(unix)]
fn heard(hits: &std::path::Path) -> usize {
    std::fs::read_to_string(hits)
        .unwrap_or_default()
        .lines()
        .count()
}

#[cfg(unix)]
fn ready_pid(ready: &std::path::Path) -> i32 {
    crate::test_helper::eventually(Duration::from_secs(5), || {
        let read = std::fs::read_to_string(ready).unwrap_or_default();
        read.strip_suffix('\n').and_then(|pid| pid.parse().ok())
    })
    .expect("the process never wrote its pid")
}

/// Cancel before dispatch if `early`, otherwise after the child signals readiness.
#[cfg(unix)]
fn struck(cause: CancelCause, early: bool) -> CancelCause {
    let dir = tempfile::tempdir().expect("a temp dir");
    let marker = dir.path().join("running");
    let mut shell = crate::test_helper::core_shell();
    let scope = shell.run_cancel_handle();
    if early {
        scope.cancel(cause);
    }
    let canceller = (!early).then(|| {
        let (scope, marker) = (scope.clone(), marker.clone());
        std::thread::spawn(move || {
            crate::test_helper::eventually(Duration::from_secs(5), || {
                marker.exists().then_some(())
            })
            .expect("the child never touched its marker");
            scope.cancel(cause);
        })
    });
    let src = format!("sh -c 'touch {}; exec sleep 30'", marker.display());
    let report = shell.run_under(
        &scope,
        crate::shell::run::RunRequest::from(crate::protocol::Run::captured(
            src.as_str(),
            crate::source::SourceOrigin::named("<test>"),
        )),
    );
    if let Some(canceller) = canceller {
        canceller.join().expect("canceller thread");
    }
    match report {
        crate::shell::run::RunReport::Ran {
            ending: End::Stopped(Stop { cause, .. }),
            ..
        } => cause,
        _ => panic!("a struck run must stop"),
    }
}

#[cfg(unix)]
#[test]
fn a_cancellation_reports_alike_before_and_during_a_command() {
    for cause in [
        CancelCause::Interrupted,
        CancelCause::Cancelled,
        CancelCause::TimedOut,
        CancelCause::Terminated,
        CancelCause::Aborted,
    ] {
        let (before, during) = (struck(cause, true), struck(cause, false));
        assert_eq!(before, during, "{cause:?}: cause");
        assert_eq!(before, cause, "{cause:?}: reported cause");
    }
}

/// The drain join responds to the deadline by killing the group that holds its pipe.
#[cfg(unix)]
#[test]
fn a_descendant_holding_the_pipe_does_not_hold_the_run() {
    assert_walled_within_2s("/bin/sh -c 'sleep 30 & exit 0'");
}

/// Pipeline settlement must also honour the deadline during drain joins.
#[cfg(unix)]
#[test]
fn a_pipelines_pump_survivor_does_not_hold_the_run() {
    assert_walled_within_2s("^true | /bin/sh -c 'sleep 30 & exit 0'");
}

#[cfg(unix)]
fn assert_walled_within_2s(src: &str) {
    let mut shell = crate::test_helper::core_shell();
    let scope = shell.run_cancel_handle();
    let run = crate::protocol::Run {
        wall: Some(Duration::from_millis(300)),
        ..crate::protocol::Run::captured(src, crate::source::SourceOrigin::named("<test>"))
    };
    let t0 = Instant::now();
    let report = shell.run_under(&scope, crate::shell::run::RunRequest::from(run));
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "held for {:?}",
        t0.elapsed()
    );
    let crate::shell::run::RunReport::Ran { ending, .. } = report else {
        panic!("the run must reach evaluation");
    };
    assert!(
        matches!(
            ending,
            End::Stopped(Stop {
                cause: CancelCause::TimedOut,
                ..
            })
        ),
        "{ending:?}"
    );
}

/// After SIGINT grace, the group kill must reach a grandchild that survived SIGINT.
#[cfg(unix)]
#[test]
fn interrupt_tears_down_external_subprocess_tree() {
    let mut cmd = crate::process::Launch::new("/bin/sh");
    cmd.args(["-c", "sleep 30 & echo $!; wait"])
        .stdout(crate::process::StdioSpec::Piped);

    let Spawned {
        mut child,
        group,
        terminal,
        domain,
    } = spawned(cmd);
    assert!(
        matches!(group, crate::process::Group::Owns),
        "spawn_leader yields a group the child owns"
    );

    // Take stdout before registration discards the unconnected pipe. The
    // child prints the grandchild's PID at startup.
    let stdout = child.take_stdout().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        let mut line = String::new();
        std::io::BufReader::new(stdout).read_line(&mut line).ok();
        line
    });
    let lone = Spawned {
        child,
        group,
        terminal,
        domain,
    };

    let striker = SessionScope::default().child();
    let shell = lone_shell(&striker);
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        striker.cancel(CancelCause::Interrupted);
    });

    let t0 = Instant::now();
    let _ = lone_end(lone, &shell);
    let elapsed = t0.elapsed();
    canceller.join().expect("canceller thread");

    // The ceiling is below the child's sleep; it must end by teardown.
    assert!(
        elapsed.as_secs() < 10,
        "interrupt teardown must not block on the child's own sleep: returned after {elapsed:?}"
    );

    // Poll for ESRCH to allow for reaping after SIGKILL.
    let line = reader.join().expect("reader thread");
    let gc_pid: i32 = line
        .trim()
        .parse()
        .expect("the grandchild printed its pid on stdout");
    let mut alive = true;
    for _ in 0..50 {
        if rustix::process::test_kill_process(rustix::process::Pid::from_raw(gc_pid).unwrap())
            .is_err()
        {
            alive = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !alive,
        "the forked grandchild (pid {gc_pid}) survived the interrupt teardown"
    );
}

#[cfg(unix)]
#[test]
fn wait_revives_an_ownerless_sigstopped_child() {
    let mut cmd = crate::process::Launch::new("/bin/sleep");
    cmd.arg("0.2");
    let lone = spawned(cmd);
    let pid = rustix::process::Pid::from_raw(lone.child.id().cast_signed()).expect("a live pid");
    rustix::process::kill_process(pid, rustix::process::Signal::STOP).expect("SIGSTOP the sleep");

    let scope = SessionScope::default().child();
    let shell = lone_shell(&scope);
    let t0 = Instant::now();
    let _ = lone_end(lone, &shell);
    let elapsed = t0.elapsed();

    assert!(
        elapsed.as_secs() < 5,
        "a SIGSTOP'd child must be revived rather than hung: took {elapsed:?}"
    );
}

/// The member waiter sends grace signals for causes below its stage scope.
/// A cause on the stage scope belongs to the group owner.
#[cfg(unix)]
#[test]
fn a_members_waiter_signals_only_what_its_owner_does_not_deliver() {
    for (strike_stage, expected) in [(false, 1), (true, 0)] {
        let dir = tempfile::tempdir().expect("a temp dir");
        let (hits, ready) = (dir.path().join("hits"), dir.path().join("ready"));
        let mut cmd = crate::process::Launch::new("/bin/sh");
        cmd.args([
            "-c",
            &format!(
                "trap 'echo x >> {}' INT TERM; : > {}; while :; do sleep 0.05; done",
                hits.display(),
                ready.display()
            ),
        ]);
        // Use the child's group to model a pipeline membership.
        let Spawned {
            child,
            terminal,
            domain,
            ..
        } = spawned(cmd);
        let label = crate::process::Pgid::from_raw(child.id().cast_signed()).expect("a pid");
        let stage = SessionScope::default().child();
        let own = stage.child();
        let lone = Spawned {
            child,
            group: crate::process::Group::Joins(Membership::new(label, Scope::clone(&stage))),
            terminal,
            domain,
        };
        let shell = lone_shell(&own);
        let striker = std::thread::spawn(move || {
            crate::test_helper::eventually(Duration::from_secs(5), || ready.exists().then_some(()))
                .expect("the trapper never set its trap");
            let struck = if strike_stage { stage } else { own };
            struck.cancel(CancelCause::TimedOut);
        });

        let (outcome, _) = lone_end(lone, &shell);
        striker.join().expect("striker thread");

        assert_eq!(heard(&hits), expected, "strike_stage={strike_stage}");
        assert_eq!(
            outcome,
            WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL)),
            "strike_stage={strike_stage}: the trapper outlives its grace"
        );
    }
}

/// A shell-group child receives terminal Ctrl-C with ral; teardown skips
/// the duplicate interrupt but still sends other owed signals.
#[cfg(unix)]
#[test]
fn a_child_sharing_rals_group_is_sent_no_second_interrupt() {
    for (cause, expected) in [(CancelCause::Interrupted, 0), (CancelCause::TimedOut, 1)] {
        let dir = tempfile::tempdir().expect("a temp dir");
        let (hits, ready) = (dir.path().join("hits"), dir.path().join("ready"));
        let mut cmd = crate::process::Launch::new("/bin/sh");
        cmd.args([
            "-c",
            &format!(
                "trap 'echo x >> {}' INT TERM; : > {}; while :; do sleep 0.05; done",
                hits.display(),
                ready.display()
            ),
        ]);
        let lone = cmd
            .spawn(
                crate::process::Placement::Inherit,
                &SessionScope::default().child(),
            )
            .expect("spawn");

        let scope = SessionScope::default().child();
        let shell = lone_shell(&scope);
        let striker = std::thread::spawn(move || {
            crate::test_helper::eventually(Duration::from_secs(5), || ready.exists().then_some(()))
                .expect("the trapper never set its trap");
            scope.cancel(cause);
        });

        let (outcome, _) = lone_end(lone, &shell);
        striker.join().expect("striker thread");

        assert_eq!(heard(&hits), expected, "{cause:?}");
        assert_eq!(
            outcome,
            WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL)),
            "{cause:?}: the trapper outlives its grace"
        );
    }
}

/// A stopped group member must resume to handle the grace signal before the kill.
#[cfg(unix)]
#[test]
fn a_stopped_member_of_a_lone_group_hears_its_grace_signal() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let (hits, ready, member) = (
        dir.path().join("hits"),
        dir.path().join("ready"),
        dir.path().join("member.sh"),
    );
    std::fs::write(
        &member,
        format!(
            "trap 'echo x >> {}' TERM; echo $$ > {}; while :; do sleep 0.05; done\n",
            hits.display(),
            ready.display()
        ),
    )
    .expect("write the member's script");
    let mut cmd = crate::process::Launch::new("/bin/sh");
    cmd.args([
        "-c",
        &format!(
            "trap : TERM; /bin/sh {} & while :; do sleep 0.05; done",
            member.display()
        ),
    ]);
    let lone = spawned(cmd);

    let scope = SessionScope::default().child();
    let shell = lone_shell(&scope);
    let striker = std::thread::spawn(move || {
        let pid = ready_pid(&ready);
        unsafe { libc::kill(pid, libc::SIGSTOP) };
        scope.cancel(CancelCause::TimedOut);
    });

    let _ = lone_end(lone, &shell);
    striker.join().expect("striker thread");

    assert_eq!(heard(&hits), 1, "the stopped member never ran its trap");
}

/// On drop, a PID kill can leave a descendant holding the pipe; pumps detach.
#[cfg(unix)]
#[test]
fn a_dropped_lone_collector_never_joins_its_pumps() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let pidfile = dir.path().join("survivor");
    let mut cmd = crate::process::Launch::new("/bin/sh");
    cmd.args([
        "-c",
        &format!("sleep 30 & echo $! > {}; exec sleep 30", pidfile.display()),
    ]);
    let scope = SessionScope::default().child();
    let shell = lone_shell(&scope);
    let (lone, drains) = captured(
        cmd,
        Some(crate::process::Placement::Inherit),
        &shell.scope,
        crate::process::StdioSpec::Null,
    );
    let collect = CollectState::lone(unconfined(lone, "sh", drains), &shell);
    let survivor = ready_pid(&pidfile);

    let t0 = Instant::now();
    drop(collect);
    let elapsed = t0.elapsed();
    unsafe { libc::kill(survivor, libc::SIGKILL) };

    assert!(
        elapsed < Duration::from_secs(2),
        "the drop joined: {elapsed:?}"
    );
}

/// Keep a standalone leader unreaped while settlement can still signal its group.
#[cfg(unix)]
#[test]
fn a_lone_leader_is_reaped_only_once_settled() {
    let mut cmd = crate::process::Launch::new("/bin/sh");
    cmd.args(["-c", "exit 3"]);
    let lone = spawned(cmd);
    let pid = lone.child.id();
    let alive = || unsafe { libc::kill(pid.cast_signed(), 0) } == 0;

    let scope = SessionScope::default().child();
    let shell = lone_shell(&scope);
    let mut collect = CollectState::lone(unconfined(lone, "sh", Drains::default()), &shell);
    collect.drive();
    assert!(alive(), "the filed leader must still be a zombie");

    let settled = collect.settle_lone();
    assert!(matches!(settled, Err(Break::Error(_))), "{settled:?}");
    assert!(!alive(), "a settled leader must be reaped");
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
                domain: None,
                drains: Drains::default(),
                name: "sh".into(),
                frame: Some(Box::new(stage_frame(&shell, CommandRecord::silent()))),
                denials,
            },
            outcome: WaitOutcome::Exited(code.expect("the stage exits")),
            sent: None,
        };
        let staged = error(stage.settle(&shell, window(&scope)).end);
        assert_eq!(
            staged.hints().first().map(|h| &**h),
            hint,
            "staged, {confined}"
        );
    }
}

/// The terminal cancellation lets the drain join kill the remaining pipe holder.
#[cfg(unix)]
#[test]
fn a_lone_foreground_childs_terminal_cancellation_precedes_drain_joins() {
    crate::test_helper::subprocess::isolated(
        "shell::exec::pipeline::collect::tests::a_lone_foreground_childs_terminal_cancellation_precedes_drain_joins",
        || {
            let frame = SessionScope::default().child();
            let shell = lone_shell(&frame);
            let terminal = assumed_terminal(&frame);
            let (mut lone, drains, mut descendant) = captured_descendant(None, &shell.scope, true);
            lone.terminal = terminal;

            let mut collect = CollectState::lone(unconfined(lone, "sh", drains), &shell);
            descendant.expect(b'R').expect("descendant holds stdout");
            let t0 = Instant::now();
            collect.drive();
            let settled = collect.settle_lone();

            assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
            assert_eq!(frame.cause(), Some(CancelCause::Interrupted));
            assert!(
                matches!(
                    settled,
                    Err(Break::Escape(Escape::Stopped(Stop {
                        cause: CancelCause::Interrupted,
                        ..
                    })))
                ),
                "{settled:?}"
            );
        },
    );
}

/// A terminal interrupt after reclamation ends the remaining pipe holder.
#[cfg(unix)]
#[test]
fn a_pipelines_terminal_returns_before_its_pumps_are_joined() {
    crate::test_helper::terminal::isolated(
        "shell::exec::pipeline::collect::tests::a_pipelines_terminal_returns_before_its_pumps_are_joined",
        crate::test_helper::terminal::Mode::Controlling,
        |pty| {
            let frame = SessionScope::default().child();
            let shell = lone_shell(&frame);
            let (tx, rx) = std::sync::mpsc::channel();
            let (mut group, _) = PipelineGroup::prepare(tx.clone(), None).expect("anchor spawns");
            let before = rustix::termios::tcgetattr(pty.slave()).expect("initial modes");
            let mut collect = CollectState::new(
                rx,
                group.group(),
                group.owned(),
                assumed_terminal(&frame),
                shell.scope.clone(),
                Duration::ZERO,
            );
            let mut changed = before.clone();
            changed
                .local_modes
                .toggle(rustix::termios::LocalModes::ECHO);
            rustix::termios::tcsetattr(
                pty.slave(),
                rustix::termios::OptionalActions::Now,
                &changed,
            )
            .expect("change modes while held");
            let (Spawned { child, .. }, drains, mut descendant) =
                captured_descendant(Some(joining(&group)), &shell.scope, false);
            let slot = Slot { ix: 0, tx };
            let stage = LiveExternal {
                watch: slot.watch(child),
                payload: None,
                end: ExternalEnd {
                    domain: None,
                    drains,
                    name: "sh".into(),
                    frame: Some(Box::new(stage_frame(&shell, CommandRecord::silent()))),
                    denials: None,
                },
            };
            collect.push(StageHandle::new(StageKind::External(stage), None, slot));

            descendant.expect(b'R').expect("descendant holds stdout");
            collect.drive();
            group.end_anchor();
            let observed = collect.vacate();
            crate::test_helper::terminal::assert_modes(
                &rustix::termios::tcgetattr(pty.slave()).expect("restored modes"),
                &before,
            );

            let t0 = Instant::now();
            frame.cancel(CancelCause::Interrupted);
            for end in observed.into_iter().flatten() {
                end.settle(&shell, collect.window());
            }
            assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
            drop(collect);
            drop(group);
        },
    );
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
        Slot { ix: 0, tx },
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
    let lone = owned(launch.spawn_leader(&shell.scope).expect("spawn cmd.exe"));
    assert!(
        lone.child.group().is_some(),
        "a leader's spawn registers its Job"
    );

    let settled = unconfined(lone, "cmd", Drains::default()).collect(&shell);

    assert!(settled.is_ok(), "{settled:?}");
}
