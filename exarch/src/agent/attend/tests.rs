use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::bus::Signal;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Display, NonEmpty, Record, Transcript, Voice};
use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, SessionScope};
use std::time::Duration;

mod dispatch;
mod lifecycle;
mod probe;

fn human_exchange(agent: &mut Agent, text: &str) -> AgentOutcome {
    if agent.address().parent().is_none() && agent.fleet.launch.policy.returns {
        agent.seed(text.into());
    } else {
        agent.address().steer(text.into(), None).unwrap();
    }
    let exchange = agent.take_exchange().expect("an input is taken up");
    agent.exchange(&exchange)
}

fn fixture_message(from: &crate::bus::AgentMailbox, to: &crate::bus::AgentAddress, text: &str) {
    let note = |_| {
        let text = "fixture message".into();
        NonEmpty::one(Forensic::SystemNote { text }.into())
    };
    from.message(to, text, note).unwrap();
}

fn settle(agent: &mut Agent, last: AgentOutcome) {
    let Next::Settled { stopped, owes } = agent.mailbox.next() else {
        panic!("an empty job with no pending helpers settles")
    };
    agent.settled(stopped, owes, Some(last));
}

fn close(agent: &Agent) {
    agent.mailbox.close(Cause::Ended, None).unwrap();
}

/// Whether `record` is told by exarch in the middle of a prompt.
fn is_nudge(record: &Record) -> bool {
    matches!(
        record,
        Record::Transcript(
            Transcript::Notice { .. }
                | Transcript::Steering {
                    voice: Voice::Relay,
                    ..
                }
        )
    )
}

fn count(records: &[Record], wanted: fn(&Record) -> bool) -> usize {
    records.iter().filter(|record| wanted(record)).count()
}

fn records_for(rx: &crate::bus::BusReceiver, id: crate::record::AgentId) -> Vec<Record> {
    rx.drain_pending()
        .into_iter()
        .filter_map(|signal| match signal {
            Signal::Commit(commits) => Some(commits),
            _ => None,
        })
        .flatten()
        .filter(|commit| commit.agent() == id)
        .flat_map(crate::record::Commit::into_records)
        .map(crate::record::Recorded::into_value)
        .collect()
}

#[test]
fn a_writer_failure_cuts_the_run_and_does_not_manufacture_a_report() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child().unwrap();
    take_task(&mut helper.mailbox);
    open_tool_batch(&mut helper, vec![ral_call("owed", "pwd")]);
    let bytes = helper.run_dir().read(crate::record::RECORD).unwrap();
    helper.seam().fail_after(0);
    assert!(helper.abort_unready().is_err());
    assert!(!helper.address().is_live());
    assert!(!parent.address().is_live());
    assert_eq!(parent.address().queued_posts(), []);
    assert_eq!(helper.run_dir().read(crate::record::RECORD).unwrap(), bytes);
    let feed = observe(&parent);
    let address = launch_child(&mut parent, helper, None);
    let [fault] = parent
        .body
        .nursery
        .join(address.id())
        .try_into()
        .unwrap_or_else(|failures: Vec<_>| panic!("one writer failure: {failures:?}"));
    assert!(feed.rx().drain_pending().iter().any(|signal| matches!(signal,
        Signal::Transient(id, Transient::Died { reason: Cause::Recording(_), failures }) if *id == address.id() && failures == std::slice::from_ref(&fault))));
    assert!(address.inspect(|view| view.report().is_none()).unwrap());
}

#[test]
fn ordinary_log_refusal_repairs_and_remains_usable() {
    let mut agent = Agent::for_test("system").unwrap();
    open_tool_batch(&mut agent, vec![ral_call("owed", "pwd")]);
    let outcome = agent.deliberate_with_prompt(
        &SessionScope::default().child(),
        crate::agent::Prompt::human("while results are owed".into()),
    );
    assert!(matches!(outcome, Err(Fault::Refused(_))));
    assert!(agent.is_ready());
    set_provider(&mut agent, replying(&["42"]));
    let outcome = human_exchange(&mut agent, "now admissible");
    assert!(matches!(outcome, AgentOutcome::Replied));
}

#[test]
fn stop_after_a_mid_job_take_preserves_the_prompt_but_runs_no_turn() {
    let mut agent = Agent::for_test("system").unwrap();
    let feed = observe(&agent);
    let rx = feed.rx();
    agent.address().steer("initial job".into(), None).unwrap();
    let _prior = take_job(&mut agent.mailbox).unwrap();
    agent
        .address()
        .steer("old".into(), Some("preface".into()))
        .unwrap();
    agent.address().steer("fragment".into(), None).unwrap();
    let posts = agent.address().queued_posts();
    drop(rx.drain_pending());
    let before = agent.seam().sync_count();
    let exchange = agent.take_exchange().unwrap();
    assert_eq!(agent.seam().sync_count(), before);
    assert!(matches!(records_for(rx, agent.id()).as_slice(), [
        Record::Control(Control::Taken { posts: taken }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, preface: Some(preface), .. }),
    ] if taken.iter().copied().eq(posts) && text == "old\nfragment" && preface == "preface"));
    let job = agent
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    assert_eq!(agent.address().stop(job).unwrap(), Some(Vec::new()));
    agent.address().steer("fresh".into(), None).unwrap();
    assert!(matches!(agent.exchange(&exchange), AgentOutcome::Cancelled));
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert_eq!(agent.address().queued(), ["fresh"]);
    assert!(
        !records_for(rx, agent.id())
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
    );
}

#[test]
fn an_interactive_root_cannot_reply_without_a_taken_seed() {
    let mut root = trunk(false);
    let source = "exarch-agents `reply 1";
    let text = root.ral(&SessionScope::default().child(), source, 5).text;
    assert!(
        text.contains("you converse with the human; you do not return"),
        "{text}"
    );
}

/// The nudges continue the one prompt: they are notices, not new prompts.
#[test]
fn a_helper_without_a_reply_nudges_then_fails_at_rest() {
    let parent = trunk(false);
    let mut helper = parent.fresh_child().unwrap();
    let script = (0..4).fold(Script::new(), |script, _| {
        script.then(Reply::text("prose, no reply"))
    });
    set_provider(&mut helper, scripted("test-model", script));
    let feed = observe(&helper);
    let exchange = helper.take_exchange().expect("the birth task");
    let outcome = helper.exchange(&exchange);
    assert!(matches!(outcome, AgentOutcome::Failed(Cause::NoReply)));
    settle(&mut helper, outcome);
    let report = helper.address().inspect(|view| view.report().cloned());
    assert_eq!(report.unwrap(), Some(Status::Failed(Cause::NoReply)));
    let records = records_for(feed.rx(), helper.id());
    let nudge = |r: &Record| matches!(r, Record::Forensic(Forensic::Nudge { .. }));
    let prompt = |r: &Record| matches!(r, Record::Transcript(Transcript::UserPrompt { .. }));
    assert_eq!(count(&records, nudge), 3);
    assert_eq!(count(&records, is_nudge), 3);
    assert_eq!(count(&records, prompt), 1);
    close(&helper);
}

#[test]
fn a_provider_panic_quiesces_and_does_not_prevent_a_later_reply() {
    let mut agent = Agent::for_test("system").unwrap();
    let script = Script::new().then(Reply::panicking());
    set_provider(&mut agent, scripted("test-model", script));
    let feed = observe(&agent);
    let panicked = human_exchange(&mut agent, "crash");
    assert!(
        matches!(&panicked, AgentOutcome::Failed(Cause::Panicked(text)) if text.starts_with(WORKER_PANIC_PREFIX))
    );
    assert!(agent.is_ready());
    settle(&mut agent, panicked);
    set_provider(&mut agent, replying(&["42"]));
    let recovered = human_exchange(&mut agent, "recover");
    assert!(matches!(recovered, AgentOutcome::Replied));
    let told = |r: &Record| matches!(r, Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX));
    assert_eq!(count(&records_for(feed.rx(), agent.id()), told), 1);
}

#[test]
fn the_pin_reminder_continues_the_prompt_only_once_and_never_in_chat() {
    let mut agent = trunk(false);
    let feed = observe(&agent);
    agent.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "ship the reminder"]]]]"#,
        5,
    );
    let script = Script::new()
        .then(Reply::text("working"))
        .then(Reply::text("still working"));
    set_provider(&mut agent, scripted("test-model", script));
    let _ = human_exchange(&mut agent, "continue");
    assert_eq!(count(&records_for(feed.rx(), agent.id()), is_nudge), 1);
    let messages = serde_json::to_string(&agent.rendered_messages()).unwrap();
    assert!(messages.contains("There is pinned state: ship the reminder"));

    let mut chat = chat_trunk();
    let feed = observe(&chat);
    let script = Script::new().then(Reply::empty());
    set_provider(&mut chat, scripted("test-model", script));
    let _ = human_exchange(&mut chat, "hello");
    assert_eq!(count(&records_for(feed.rx(), chat.id()), is_nudge), 0);
}

#[test]
fn resume_rebooks_on_one_line_and_one_sync_per_booking() {
    let mut agent = Agent::for_test("system").unwrap();
    let feed = observe(&agent);
    let rx = feed.rx();
    assert!(matches!(rx.try_recv().unwrap(), Signal::Born(..)));
    let now = jiff::Timestamp::now();
    let mut booking = None;
    for hours in [5, 6] {
        let at = now.checked_add(Duration::from_hours(hours)).unwrap();
        let before = agent.seam().sync_count();
        agent.resume_at(at, Limit::Allowance).unwrap();
        assert_eq!(agent.seam().sync_count() - before, 1);
        let Signal::Commit(commits) = rx.try_recv().unwrap() else {
            panic!("one resume booking decision")
        };
        assert!(commits.rest.is_empty());
        let commit = commits.first;
        assert!(matches!(commit.values().as_slice(), [
            Record::Control(Control::Scheduled { label, schedule }), Record::Forensic(Forensic::SystemNote { .. }),
        ] if label == RESUME_LABEL && schedule.origin == ScheduleOrigin::ProviderReset && schedule.next_unix_ms == u64::try_from(at.as_millisecond()).unwrap()));
        assert_eq!(agent.seam().sync_targets().last(), Some(&commit.number()));
        let booked = *booking.get_or_insert_with(|| commit.number());
        assert_eq!(
            agent
                .address()
                .inspect(|view| view.schedules().booked(RESUME_LABEL))
                .unwrap(),
            Some(booked)
        );
    }
}

#[test]
fn failed_payment_never_changes_a_fold_and_never_posts_to_the_parent() {
    for owed in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child().unwrap();
        take_task(&mut child.mailbox);
        if !owed {
            child.report(Status::Replied(FOValue::Unit));
            let _report = drain_one(&mut parent.mailbox);
        }
        let handle = child.address();
        let status = handle.inspect(|v| v.report().cloned()).unwrap();
        let bytes = child.run_dir().read(crate::record::RECORD).unwrap();
        child.seam().fail_after(0);
        assert!(child.mailbox.deliver_report(Status::Stopped).is_err());
        assert_eq!(
            handle
                .inspect(|view| (view.report().cloned(), view.owes()))
                .unwrap(),
            (status, owed)
        );
        assert_eq!(parent.address().queued_posts(), []);
        assert!(!parent.address().is_live());
        assert_eq!(child.run_dir().read(crate::record::RECORD).unwrap(), bytes);
    }
}

#[test]
fn a_panic_under_the_run_lock_cannot_replace_an_earlier_writer_failure() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let agent = trunk(false);
    let handle = agent.address();
    agent.seam().fail_after(0);
    let text = "lost".into();
    let fault = agent.seam().emit(Display::Answer { text }).unwrap_err();
    let poison = || handle.inspect(|_| panic!("poison after recording failed"));
    assert!(catch_unwind(AssertUnwindSafe(poison)).is_err());
    let now = handle.inspect(|_| ()).unwrap_err();
    assert_eq!(now.to_string(), fault.to_string());
}

/// A conversing root whose context fills four tenths of its window, answered now
/// by a model whose cache would live an hour.
fn full(script: Script) -> Agent {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.resume_on_reset = true;
    let mut agent = Agent::for_test_with(launch).unwrap();
    set_provider(&mut agent, scripted("claude-opus-5-6", script));
    agent
        .mailbox
        .narrow_window("claude-opus-5-6", 64_000)
        .unwrap();
    close_exchange(&mut agent, &"x".repeat(100_000), "read");
    agent.seam().certify().unwrap();
    assert!(agent.asks_at().is_none(), "whoever opens a run is there");
    agent.body.nudges.asked_at_rest = false;
    // A gated root's next job is released by its gate.
    let _ = agent.address().release();
    agent.mailbox.wake_at(Some(Instant::now()));
    agent
}

fn requests(agent: &Agent) -> usize {
    let started =
        |record: &&Record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. }));
    let commits = crate::bus::commits(agent.seam());
    let records = commits.iter().flat_map(crate::record::Commit::values);
    records.filter(started).count()
}

fn echoes(times: usize) -> Script {
    (0..times).fold(Script::new(), |script, i| {
        script.then(Reply::tool_calls(vec![ral_call(
            &format!("c{i}"),
            "echo hi",
        )]))
    })
}

#[test]
fn an_agent_at_rest_gives_its_list_and_makes_no_request_after_it() {
    let call = "exarch-context `gist [[from: 1, to: 2, text: 'the x']]";
    let script = Script::new().then(Reply::tool_calls(vec![ral_call("c", call)]));
    let mut agent = full(script);
    assert!(agent.asks_at().is_some());
    let exchange = agent.ask_at_rest().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    assert_eq!(requests(&agent), 1);
    assert!(agent.body.log.context().any_waiting());
    assert!(agent.asks_at().is_none(), "once in a rest");
    let reading = agent.body.reading(Some(64_000));
    assert!(!reading.worth_asking(), "the gists suffice");
}

#[test]
fn a_stubborn_agent_at_rest_is_left_after_three_requests() {
    let mut agent = full(echoes(5));
    let exchange = agent.ask_at_rest().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    assert_eq!(requests(&agent), 3);
}

#[test]
fn a_person_who_comes_meanwhile_is_answered_without_a_bound() {
    let mut agent = full(echoes(4).then(Reply::text("hello")));
    let nudged = agent.ask_at_rest().unwrap().expect("worth asking");
    let _ = agent.address().steer("I am back".into(), None).unwrap();
    let _ = agent.exchange(&nudged);
    assert_eq!(requests(&agent), 0);
    let theirs = agent.take_exchange().expect("the prompt is taken up");
    let _ = agent.exchange(&theirs);
    assert_eq!(requests(&agent), 5);
    assert!(agent.asks_at().is_some(), "a new rest");
}

#[test]
fn a_limit_met_unattended_books_no_resume() {
    let hours = Duration::from_hours(5);
    let limit = || {
        ProviderError::Refused(crate::provider::Refusal {
            resets_at: Some(jiff::Timestamp::now().checked_add(hours).unwrap()),
            ..crate::provider::Refusal::for_test(Limit::Allowance, None)
        })
    };
    let mut agent = full(Script::new().then(Reply::error(limit())));
    let exchange = agent.ask_at_rest().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    let booked = |agent: &Agent| {
        let booked = agent
            .address()
            .inspect(|view| view.schedules().booked(RESUME_LABEL));
        booked.unwrap().is_some()
    };
    assert!(!booked(&agent));
    agent.body.nudges.attended();
    agent.record_failure(&limit()).unwrap();
    assert!(booked(&agent), "as it would for a person");
}

#[test]
fn nobody_is_asked_without_a_cache_a_tool_or_a_need() {
    let parent = trunk(false);
    for mut agent in [trunk(true), chat_trunk(), parent.fresh_child().unwrap()] {
        set_provider(&mut agent, scripted("claude-opus-5-6", Script::new()));
        close_exchange(&mut agent, "one", "two");
        agent.body.nudges.asked_at_rest = false;
        assert!(agent.asks_at().is_none());
    }
    let mut unsaid = full(Script::new());
    set_provider(&mut unsaid, scripted("glm-6", Script::new()));
    assert!(unsaid.asks_at().is_none(), "no service says how long");

    let mut small = full(Script::new());
    small.body.log.rewind(1).unwrap();
    close_exchange(&mut small, "one", "two");
    small.seam().certify().unwrap();
    assert!(small.ask_at_rest().unwrap().is_none(), "little to shorten");

    let mut met = full(Script::new());
    let _ = met.address().steer("I am back".into(), None).unwrap();
    assert!(met.ask_at_rest().unwrap().is_none(), "somebody has come");
}
