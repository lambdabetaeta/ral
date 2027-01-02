use super::*;
use crate::agent::testkit::{
    HeldWorker, WORKER_REGISTRY_TEST_BUILTINS, dressed_trunk, dropped, helper_of, here, join_one,
    only_commit, take_task, torn_down, waits, workers,
};
use crate::agent::{Agent, Prompt, RebindOutcome, Successor};
use crate::exarchate::{PostDetail, all_commits};
use crate::record::{
    Cause, Commit, Control, PostId, Record, Sender, Status, Survivors, Transcript,
};
use ral_core::fact::WorkerState;
use ral_core::process::SessionScope;
use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
use ral_core::test_access::cancel_worker_for_cleanup;
use ral_core::test_helper::eventually;
use std::sync::Arc;
use std::time::Duration;

fn surface(id: u64, title: &str) -> DoneEvent {
    DoneEvent {
        id: WorkerId(id),
        title: title.into(),
        elapsed_ms: 25,
        outcome: Done::Ok(()),
    }
}

fn vetted(session: &Agent, done: DoneEvent) -> Option<Prompt> {
    session.prompt_for_input(&Sender::Surface, "", Some(&PostDetail::Done(done)))
}

fn take_line(session: &mut Agent, accepted: bool) -> Commit {
    let since = here(&session.fleet.exarchate);
    let before = session.emitter().sync_count();
    assert_eq!(session.take_exchange().is_some(), accepted);
    assert_eq!(
        session.emitter().sync_count(),
        before,
        "take-up does not sync"
    );
    only_commit(&session.fleet.exarchate, since)
}

#[test]
fn a_child_report_is_taken_with_its_display_and_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let helper = session.fresh_child_named("helper").unwrap();
    let report = || {
        helper
            .mailbox
            .deliver_report(Status::Failed(Cause::NoReply))
            .unwrap();
    };
    let address = session.mailbox.address().clone();
    report();
    let accepted = address.queued_posts();
    let take = take_line(&mut session, true);
    let records = take.values();
    assert!(
        matches!(records.as_slice(), [
        Record::Control(Control::JobOpened),
        Record::Control(Control::Taken { posts }),
        Record::Display(ViewEvent::SubagentDone { name, outcome, .. }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Relay, .. }),
    ] if posts.iter().copied().eq(accepted) && name == "helper"
        && *outcome == Status::Failed(Cause::NoReply) && text.contains("helper")),
        "{records:?}"
    );
}

/// An effect is in the log while its worker still runs, and posts nothing.
#[test]
fn a_running_worker_has_its_edit_in_the_log() {
    let held = HeldWorker::new("test-arrival-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| runtime.install_captured_builtins(&builtins));
    let _release = held.release_on_drop();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("made");
    let since = here(&session.fleet.exarchate);
    let source = format!(
        "let h = spawn \"edits\" {{ echo hi > '{}'\ntest-arrival-hold }}",
        ral_core::path::shown(&file)
    );
    session.ral(&SessionScope::default().child(), &source, 10);
    held.wait_entered();

    let edited = all_commits(&session.fleet.exarchate, Some(since))
        .iter()
        .flat_map(Commit::values)
        .any(|record| {
            matches!(record, Record::Display(ViewEvent::Change { change, deferred: true })
                if change.path.ends_with("made"))
        });
    assert!(edited);
    assert_eq!(session.address().queued_posts(), [] as [PostId; 0]);
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

fn spawned(session: &mut Agent, source: &str) -> PostId {
    let run = session.ral(&SessionScope::default().child(), source, 10);
    assert!(!run.failed, "{}", run.text);
    let posted = || session.address().queued_posts().first().copied();
    eventually(Duration::from_secs(10), posted).expect("the worker posts its completion")
}

fn is_quiesced(session: &Agent) -> bool {
    let job = session.address().inspect(|view| view.mail().job());
    job.unwrap().is_none()
}

/// The notice says how the worker ended and how to reach its value.
#[test]
fn an_unclaimed_worker_completion_is_taken_with_its_display_and_prompt() {
    for (source, says) in [
        ("let h = spawn \"title\" { 7 }", "(title)"),
        (
            "let h = spawn \"title\" { fail [status: 1, message: 'boom'] }",
            "(failed): boom",
        ),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        let posted = spawned(&mut session, source);
        let take = take_line(&mut session, true);
        let records = take.values();
        let [
            Record::Control(Control::JobOpened),
            Record::Control(Control::Taken { posts }),
            Record::Display(ViewEvent::Done { title, outcome, .. }),
            Record::Transcript(Transcript::UserPrompt {
                text,
                voice: Voice::Relay,
                ..
            }),
        ] = records.as_slice()
        else {
            panic!("a completion opens a job once quiesced: {records:?}");
        };
        assert!(posts.iter().copied().eq([posted]));
        assert_eq!(title, "title");
        assert_eq!(matches!(outcome, Done::Ok(())), !source.contains("fail"));
        for part in [says, "`await $h`"] {
            assert!(text.contains(part), "{text}");
        }
        assert!(
            !text.contains("!{worker"),
            "an ID recovers no handle: {text}"
        );
        assert_eq!(session.address().queued_posts(), [] as [PostId; 0]);
    }
}

#[test]
fn a_claimed_worker_does_not_wake_the_model() {
    let mut session = Agent::for_test("system").unwrap();
    let posted = spawned(&mut session, "let h = spawn \"claimed\" { 7 }\nawait $h");
    let take = take_line(&mut session, false);
    assert!(
        matches!(take.values().as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().copied().eq([posted]))
    );
    assert!(is_quiesced(&session));
}

/// A shell without the worker says that its ending was claimed; a lost one says nothing, and is
/// left for the next request to replace.
#[test]
fn a_completion_without_its_worker_is_told_only_over_a_lost_engine() {
    for lost in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        if lost {
            session.engine().transport().disconnect(dropped());
        }
        let done = surface(1, "absent");
        session
            .address()
            .worker(session.generation())
            .post_ending(done);
        let take = take_line(&mut session, lost);
        assert_eq!(take.values().len(), if lost { 4 } else { 1 });
        assert!(is_quiesced(&session) != lost && session.address().is_live());
        assert_eq!(session.disconnect_cause(), lost.then(dropped));
        assert_eq!(session.generation(), 0);
    }
}

/// Its ID is nobody's in the new shell, which is not asked.
#[test]
fn an_ending_outlives_its_shell_and_is_told_once() {
    let scope = SessionScope::default();
    let replace = |session: &mut Agent| {
        session.engine().transport().disconnect(dropped());
        let replaced = session.replace_engine(&dropped(), &scope);
        assert_eq!(replaced, Successor::Here);
    };
    let rebind = |session: &mut Agent| {
        let cwd = ral_core::host::cwd().unwrap();
        let grants = ral_core::authority::policy::GrantStack::default();
        let bound = session.rebind(grants, cwd, "rebound".into(), Survivors::Stop, &scope);
        assert_eq!(bound, RebindOutcome::Rebound);
    };
    for change in [&replace as &dyn Fn(&mut Agent), &rebind] {
        let mut session = Agent::for_test("system").unwrap();
        let posted = spawned(&mut session, "let h = spawn \"tests\" { 7 }");
        change(&mut session);
        assert_eq!(session.address().queued_posts(), [posted]);
        let take = take_line(&mut session, true);
        assert!(
            matches!(take.values().as_slice(), [
                Record::Control(Control::JobOpened),
                Record::Control(Control::Taken { posts }),
                Record::Display(ViewEvent::Done { title, .. }),
                Record::Transcript(Transcript::UserPrompt { text, .. }),
            ] if posts.iter().eq([&posted]) && title == "tests"
                && text.contains("(tests) finished")),
            "{take:?}"
        );
        assert_eq!(session.address().queued_posts(), [] as [PostId; 0]);
    }
}

#[test]
fn stopping_suppresses_wakeup_while_ready_and_running_deliver() {
    let held = HeldWorker::new("test-arrival-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        runtime.install_captured_builtins(&builtins);
    });
    let _release = held.release_on_drop();
    session.ral(
        &SessionScope::default().child(),
        "let h_run = spawn \"running\" { test-clear-block-forever }\n\
         let h_stop = spawn \"stopping\" { test-arrival-hold }\n\
         let h_ready = spawn \"ready\" { 42 }",
        10,
    );
    held.wait_entered();
    session.ral(&SessionScope::default().child(), "cancel $h_stop", 10);

    let states = || {
        let rows = session
            .engine()
            .read(&SessionScope::default(), |t| t.workers())
            .unwrap();
        let id = |title: &str, reached: fn(&WorkerState) -> bool| {
            let row = |r: &&ral_core::fact::WorkerRow| r.title == title && reached(&r.state);
            rows.iter().find(row).map(|row| row.id)
        };
        Some((
            id("running", |state| matches!(state, WorkerState::Running))?,
            id("stopping", |state| matches!(state, WorkerState::Stopping))?,
            id("ready", |state| matches!(state, WorkerState::Ready(_)))?,
        ))
    };
    let reached = eventually(Duration::from_secs(10), states);
    let (run_id, stop_id, ready_id) = reached.expect("each worker reaches its state");
    assert!(vetted(&session, surface(stop_id, "stopping")).is_none());
    assert!(vetted(&session, surface(ready_id, "ready")).is_some());
    assert!(vetted(&session, surface(run_id, "running")).is_some());
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

#[test]
fn join_collects_failures_without_a_model_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let mut helper = helper_of(&session.fleet, &session.mailbox, "helper");
    take_task(&mut helper.mailbox);
    let joined = torn_down(&["helper teardown"]);
    session.fleet.launch.adopt(Arc::clone(helper.who()), joined);
    assert!(
        waits(session.address()),
        "the admitted task still owes an answer"
    );
    helper.mailbox.close(Cause::Ended, None).unwrap();
    for _ in 0..2 {
        let failures = join_one(&session.fleet, helper.id());
        session.body.failures.extend(failures);
        assert!(!waits(session.address()));
        assert_eq!(session.body.failures, ["helper teardown"], "collected once");
    }
    assert!(
        session.take_exchange().is_some(),
        "its report survives its join"
    );
    session.body.failures.clear();
}
