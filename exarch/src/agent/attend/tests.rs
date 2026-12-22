use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::bus::Extra;
use crate::bus::Signal;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Display, NonEmpty, Record, Transcript, Voice};
use crate::record::{Post, Sender};
use ral_core::carrier::{Disconnect, Transport};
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

fn fixture_message(from: &crate::bus::AgentAddress, to: &crate::bus::AgentAddress, text: &str) {
    from.message(to, text, |posted| {
        assert!(posted, "fixture message should be admitted");
        NonEmpty::one(
            Forensic::SystemNote {
                text: "fixture message".into(),
            }
            .into(),
        )
    })
    .unwrap();
}

fn settle(agent: &mut Agent, last: AgentOutcome) {
    let owing = agent.owing();
    let Next::Settled { stopped, owes } = agent.mailbox.next(owing) else {
        panic!("an empty job with no pending helpers settles")
    };
    agent.settled(stopped, owes, Some(last));
}

fn close(agent: &Agent) {
    agent.address().close(Cause::Ended, None).unwrap();
}

fn reply(value: &str) -> Reply {
    Reply::tool_calls(vec![ral_call(
        "reply",
        &format!("exarch-agents `reply {value}"),
    )])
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
    set_provider(
        &mut agent,
        scripted("test-model", Script::new().then(reply("42"))),
    );
    assert!(matches!(
        human_exchange(&mut agent, "now admissible"),
        AgentOutcome::Replied
    ));
}

#[test]
fn stop_after_a_mid_job_take_preserves_the_prompt_but_runs_no_turn() {
    let mut agent = Agent::for_test("system").unwrap();
    let feed = observe(&agent);
    let rx = feed.rx();
    agent.address().steer("initial job".into(), None).unwrap();
    let _prior = take_job(&mut agent.mailbox, false).unwrap();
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
    for target in [false, true] {
        let mut another = target.then(|| {
            human_child(
                &mut root,
                crate::record::Memory::Amnemon,
                Some("other".into()),
            )
            .unwrap()
        });
        let agent = another.as_mut().unwrap_or(&mut root);
        let text = agent
            .ral(
                &SessionScope::default().child(),
                "exarch-agents `reply 1",
                5,
            )
            .text;
        assert!(
            text.contains("you converse with the human; you do not return"),
            "{text}"
        );
        if target {
            close(agent);
        }
    }
}

#[test]
fn a_helper_without_a_reply_nudges_then_fails_at_rest() {
    let parent = trunk(false);
    let mut helper = parent.fresh_child().unwrap();
    let script = (0..4).fold(Script::new(), |script, _| {
        script.then(Reply::text("prose, no reply"))
    });
    set_provider(&mut helper, scripted("test-model", script));
    let feed = observe(&helper);
    let exchange = helper
        .take_exchange()
        .expect("the birth task is in the mailbox");
    let outcome = helper.exchange(&exchange);
    assert!(matches!(outcome, AgentOutcome::Failed(Cause::NoReply)));
    settle(&mut helper, outcome);
    assert!(
        helper
            .address()
            .inspect(|view| matches!(view.report(), Some(Status::Failed(Cause::NoReply))))
            .unwrap()
    );
    assert_eq!(
        records_for(feed.rx(), helper.id())
            .iter()
            .filter(|r| matches!(r, Record::Forensic(Forensic::Nudge { .. })))
            .count(),
        3
    );
    close(&helper);
}

#[test]
fn a_provider_panic_quiesces_and_does_not_prevent_a_later_reply() {
    let mut agent = Agent::for_test("system").unwrap();
    set_provider(
        &mut agent,
        scripted(
            "test-model",
            Script::new().then(Reply::panicking()).then(reply("42")),
        ),
    );
    let feed = observe(&agent);
    let panicked = human_exchange(&mut agent, "crash");
    assert!(
        matches!(&panicked, AgentOutcome::Failed(Cause::Panicked(text)) if text.starts_with(WORKER_PANIC_PREFIX))
    );
    assert!(agent.is_ready());
    settle(&mut agent, panicked);
    assert!(matches!(
        human_exchange(&mut agent, "recover"),
        AgentOutcome::Replied
    ));
    assert!(
        records_for(feed.rx(), agent.id())
            .iter()
            .any(|record| matches!(record,
        Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX)))
    );
}

#[test]
fn the_pin_reminder_continues_the_prompt_only_once() {
    let mut agent = trunk(false);
    let feed = observe(&agent);
    agent.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "ship the reminder"]]]]"#,
        5,
    );
    assert!(agent.pinned_digest().unwrap().contains("ship the reminder"));
    set_provider(
        &mut agent,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::text("working"))
                .then(Reply::text("still working")),
        ),
    );
    let outcome = human_exchange(&mut agent, "continue");
    settle(&mut agent, outcome);
    assert_eq!(
        records_for(feed.rx(), agent.id())
            .iter()
            .filter(|record| matches!(record,
        Record::Forensic(Forensic::Nudge { cause, .. }) if cause == "pinned-state reminder"))
            .count(),
        1
    );
    let messages = serde_json::to_string(&agent.rendered_messages()).unwrap();
    assert!(messages.contains("There is pinned state: ship the reminder"));
}

#[test]
fn chat_does_not_nudge() {
    let mut agent = chat_trunk();
    let feed = observe(&agent);
    set_provider(
        &mut agent,
        scripted("test-model", Script::new().then(Reply::empty())),
    );
    let outcome = human_exchange(&mut agent, "hello");
    settle(&mut agent, outcome);
    assert!(
        !records_for(feed.rx(), agent.id())
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::Nudge { .. })))
    );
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
fn a_reading_worker_probe_never_replaces_or_ends_the_owner() {
    use ral_core::fact::{ConnectionClosed, ConnectionFailure};
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
    let agent = trunk(false);
    agent
        .engine()
        .transport()
        .disconnect(Disconnect::Lost(ConnectionFailure::Closed(
            ConnectionClosed::TransportDropped,
        )));
    assert!(agent.prompt_for_input(&Sender::Surface, "", None).is_some());
    assert!(
        agent
            .prompt_for_input(
                &Sender::Surface,
                "",
                Some(&Extra::Done(DoneEvent {
                    id: WorkerId(1),
                    title: "unreadable".into(),
                    elapsed_ms: 1,
                    outcome: Done::Ok(()),
                })),
            )
            .is_none()
    );
    assert!(agent.address().is_live());
    assert_eq!(agent.generation(), 0);
}

#[test]
fn a_helper_payment_retires_its_timers_and_keeps_the_parent_notice() {
    let mut root = Agent::for_test("system").unwrap();
    let mut helper = root.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    schedule(
        &mut helper,
        Trigger::After(Duration::from_hours(2)),
        "continue".into(),
        "continuation".into(),
    );
    assert_eq!(schedules(&helper).len(), 1);
    helper
        .address()
        .inspect(|view| assert!(view.owes()))
        .unwrap();
    helper.report(Status::Replied(FOValue::Unit));
    assert!(schedules(&helper).is_empty());
    assert!(
        matches!(drain_one(&mut root.mailbox), (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Replied(FOValue::Unit), .. })) if child == helper.id())
    );
    close(&helper);
}

#[test]
fn failed_payment_never_changes_a_fold_and_never_posts_to_the_parent() {
    for owed in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child().unwrap();
        take_task(&mut child.mailbox);
        if !owed {
            child.report(Status::Replied(FOValue::Unit));
            assert!(matches!(
                drain_one(&mut parent.mailbox),
                (
                    Post {
                        sender: Sender::Report { .. },
                        ..
                    },
                    Some(Extra::Ended { .. })
                )
            ));
        }
        let handle = child.address();
        let status = handle.inspect(|v| v.report().cloned()).unwrap();
        let bytes = child.run_dir().read(crate::record::RECORD).unwrap();
        child.seam().fail_after(0);
        assert!(handle.deliver_report(Status::Stopped).is_err());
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
    let parent = trunk(false);
    let child = parent.fresh_child().unwrap();
    let handle = child.address();
    child.seam().fail_after(0);
    let fault = child
        .seam()
        .emit(Display::Answer {
            text: "lost".into(),
        })
        .unwrap_err()
        .to_string();
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _result = handle.inspect(|_| panic!("poison after recording failed"));
        }))
        .is_err()
    );
    assert_eq!(handle.inspect(|_| ()).unwrap_err().to_string(), fault);
    assert_eq!(
        handle
            .deliver_report(Status::Stopped)
            .unwrap_err()
            .to_string(),
        fault
    );
    assert_eq!(parent.address().queued_posts(), []);
}

#[test]
fn the_exchange_end_mark_follows_its_prompt_even_after_a_panic() {
    let mut agent = Agent::for_test("system").unwrap();
    set_provider(
        &mut agent,
        scripted("test-model", Script::new().then(Reply::panicking())),
    );
    let feed = observe(&agent);
    let address = agent.address().clone();
    let fleet = agent.fleet.clone();
    address.steer("crash".into(), None).unwrap();
    let owner = crate::agent::spawn::attend_test(agent).unwrap();
    let mut prompted = false;
    loop {
        match feed
            .rx()
            .recv_timeout(Duration::from_secs(10))
            .expect("the exchange ends")
        {
            Signal::Commit(commits) => {
                prompted |= commits.iter().any(|commit| {
                    commit.records().iter().any(|record| {
                        matches!(
                            record.value(),
                            Record::Transcript(Transcript::UserPrompt { .. })
                        )
                    })
                });
            }
            Signal::Transient(_, Transient::ExchangeEnded) => break,
            _ => {}
        }
    }
    assert!(prompted);
    fleet.registry.exit_root(address.id(), Cause::Cancelled);
    assert_eq!(
        owner.join().unwrap().failures,
        [] as [std::string::String; 0]
    );
}
