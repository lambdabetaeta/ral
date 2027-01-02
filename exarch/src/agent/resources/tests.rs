use super::*;
use crate::agent::Agent;
use crate::agent::gauge::judge::Reading;
use crate::agent::testkit::*;
use crate::exarchate::UserAction;
use crate::record::tests::listening;
use crate::record::{AgentCommand, Memory, ScheduleOrigin};
use crate::schedule::Trigger;
use ral_core::process::SessionScope;
use ral_core::test_access::cancel_worker_for_cleanup;
use std::time::Duration;

fn probe_rows(session: &Agent) -> Vec<ProbeRow> {
    resource_rows(
        &session.body,
        session.engine(),
        &session.fleet,
        session.mailbox.address(),
        &ral_core::process::SessionScope::default(),
    )
    .expect("an identity engine never disconnects")
}

fn row<'a>(rows: &'a [ProbeRow], name: &str) -> &'a ProbeRow {
    rows.iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("the fold must emit a `{name}` row"))
}

/// The survey stands on its command's take, so a resumed view shows it again.
#[test]
fn context_card_records_a_display_commit() {
    use crate::record::{Control, Record, ViewEvent};

    let mut first = Agent::for_test("system").unwrap();
    let mut session = human_child(&mut first, Memory::Amnemon, None).unwrap();
    close_exchange(&mut session, "one", "answer");
    let handle = session.address();
    let post = handle
        .act(UserAction::Command(AgentCommand::Context))
        .unwrap();
    handle
        .act(UserAction::Command(AgentCommand::Dismiss))
        .unwrap();
    assert_eq!(session.run(), crate::record::Cause::Ended);
    assert_eq!(session.end(crate::record::Cause::Ended), [] as [String; 0]);
    let commits = crate::exarchate::commits(session.emitter());
    let survey = commits.iter().find_map(|commit| match commit.values()[..] {
        [
            Record::Control(Control::Taken { posts }),
            Record::Display(ViewEvent::Readout { card }),
        ] if posts.iter().eq([&post]) => Some(card),
        _ => None,
    });
    let card = survey.expect("the survey and its take-up commit together");
    // The prompt and its answer are one line.
    let [_, crate::card::Mark::Fields { rows }] = card.marks() else {
        panic!("the context matrix: {card:?}")
    };
    let [row] = rows.as_slice() else {
        panic!("one group: {rows:?}")
    };
    assert_eq!(row.label, "turn 1");
    let crate::card::FieldVal::Inline(spans) = &row.value else {
        panic!("an inline value: {row:?}")
    };
    assert_eq!(spans.spans[0].text, "one");
    assert!(
        spans.spans[1].text.starts_with("  turns 1–2 · "),
        "{spans:?}"
    );
}

/// A stopping worker counts against the running cap; the inbox is counted,
/// never drained; an idle source keeps its zero row.
#[test]
fn resource_rows_survey_the_agents_accumulators() {
    let held = HeldWorker::new("test-resources-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        runtime.install_captured_builtins(&builtins);
    });
    let _release = held.release_on_drop();
    let run = |session: &mut Agent, source: &str| {
        let ran = session.ral(&SessionScope::default().child(), source, 30);
        assert!(!ran.failed, "{}", ran.text);
    };
    run(
        &mut session,
        "spawn \"blocker\" { test-clear-block-forever }\n\
         let h_stop = spawn \"stopping\" { test-resources-hold }",
    );
    held.wait_entered();
    run(
        &mut session,
        "cancel $h_stop; let h_seven = spawn \"seven\" { return 7 }",
    );
    let reached = || {
        let rows = session
            .engine()
            .read(&SessionScope::default(), |t| t.workers())
            .unwrap();
        let any = |state: fn(&WorkerState) -> bool| rows.iter().any(|w| state(&w.state));
        (any(|state| matches!(state, WorkerState::Running))
            && any(|state| matches!(state, WorkerState::Stopping))
            && any(|state| matches!(state, WorkerState::Ready(_))))
        .then_some(())
    };
    ral_core::test_helper::eventually(std::time::Duration::from_secs(10), reached)
        .expect("each worker reaches its state");

    // It stays quiesced without limit, so it is not the next to end.
    let _ear = session.listening_child("ear", listening("c0")).unwrap();
    let alone = probe_rows(&session);
    let before = row(&alone, "bindings.count").current;
    let idle = row(&alone, "agents.idle").current;
    assert_eq!(idle, crate::agent::fleet::AGENT_IDLE.as_secs());
    run(&mut session, "let probe_marker = 1");
    session.address().say("hold").unwrap();
    let peer = helper_of(&session.fleet, &session.mailbox, "peer");
    post(&peer.mailbox, session.address(), "go on");
    let depths = session.address().source_depths();
    let dir_bytes = ral_core::path::tree::bytes(session.dir().path());
    let rows = probe_rows(&session);
    for (name, current) in [
        ("bindings.count", before + 1),
        ("workers.running", 2),
        ("workers.settled", 1),
        // Shell-only work has not entered the model's view.
        ("log.events", 0),
        ("disk.exarchate", dir_bytes),
        ("inbox[user]", 1),
        ("inbox[message]", 1),
        ("inbox[agent]", 0),
    ] {
        assert_eq!(row(&rows, name).current, current, "{name}");
    }
    let running = row(&rows, "workers.running");
    assert_eq!(running.cap, Some(shell_eval::LIVE_WORKER_CAP as u64));
    let settled = row(&rows, "workers.settled").note.as_deref();
    assert!(settled.is_some_and(|note| note.contains("ral calls")));
    assert_eq!(session.address().source_depths(), depths);
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

#[test]
fn the_timers_row_lists_each_booking_and_is_absent_without_one() {
    let session = Agent::for_test("system").unwrap();
    assert!(probe_rows(&session).iter().all(|r| r.name != "timers"));
    for (label, hours) in [("build", 2), ("ci", 3)] {
        let after = Trigger::After(Duration::from_hours(hours));
        let origin = ScheduleOrigin::Agent;
        book(&session.mailbox, &after, "look".into(), label, origin).unwrap();
    }
    let rows = probe_rows(&session);
    let timers = row(&rows, "timers");
    assert_eq!(timers.current, 2);
    let listed = timers.note.as_deref().unwrap();
    assert!(
        listed.starts_with("`build`: after 2h, next in "),
        "{listed}"
    );
    assert!(listed.contains("; `ci`: after 3h, next in "), "{listed}");
}

#[test]
fn the_idle_row_counts_from_the_clock_that_ends_a_helper() {
    let session = Agent::for_test("system").unwrap();
    let mut helper = helper_of(&session.fleet, &session.mailbox, "helper");
    let mut below = helper_of(&session.fleet, &helper.mailbox, "below");
    take_task(&mut below.mailbox);
    take_task(&mut helper.mailbox);
    let left = || row(&probe_rows(&session), "agents.idle").current;
    let limit = crate::agent::fleet::AGENT_IDLE;
    assert!(left() < limit.as_secs());
    let origin = ScheduleOrigin::Agent;
    book(
        &below.mailbox,
        &Trigger::After(limit),
        "look".into(),
        "ci",
        origin,
    )
    .unwrap();
    assert_eq!(left(), limit.as_secs(), "the timer holds them both");
}

#[test]
fn the_context_row_holds_the_judgments_own_figures() {
    let reading = Reading {
        window: 200_000,
        used: 12_345,
        bytes: 4_096,
        after_fold: 12_345,
        tools: true,
    };
    let rows = pressure_rows(reading);
    let tokens = row(&rows, "context.tokens");
    assert_eq!(tokens.current, 12_345);
    assert_eq!(tokens.cap, Some(100_000));
    assert_eq!(tokens.policy, Policy::Fold);
    assert!(tokens.note.as_deref().is_some_and(|n| n.contains("200000")));
    let bytes = row(&rows, "log.bytes");
    assert_eq!((bytes.current, bytes.cap), (4_096, None));
}
