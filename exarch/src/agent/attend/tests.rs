use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::bus::{AgentMailbox, Input, Signal};
use crate::provider::Refusal;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Display, Memory, Record, Recorded, Transcript, Voice};
use ral_core::carrier::{Disconnect, Transport};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, SessionScope};
use std::time::{Duration, Instant};

fn emitter(session: &Agent) -> (Emitter, crate::bus::BusReceiver) {
    let (tx, rx) = crate::bus::channel();
    (Emitter::new(tx, session.id()), rx)
}

fn human_exchange(session: &mut Agent, text: &str, emit: &Emitter) -> AgentOutcome {
    session.couple(emit);
    session.handle().steer(text.into(), None).unwrap();
    let exchange = session
        .take_exchange()
        .expect("a queued human input is taken up");
    session.exchange(&exchange, emit)
}

fn task_exchange(session: &mut Agent, text: &str, emit: &Emitter) -> AgentOutcome {
    let handle = session.handle();
    let parent = handle.parent().expect("a helper's parent");
    handle
        .0
        .address
        .post(Input::Task(crate::bus::AgentMessage {
            from: parent.id(),
            from_name: parent.0.name.clone(),
            text: text.into(),
        }))
        .unwrap();
    session.couple(emit);
    let exchange = session.take_exchange().expect("a queued task is taken up");
    session.exchange(&exchange, emit)
}

fn open_job(session: &mut Agent) -> Lease {
    session.handle().steer("fixture job".into(), None).unwrap();
    let rest = session.rest();
    take_job(&mut session.mailbox, rest).unwrap().1
}

fn next_input(session: &mut Agent) -> Option<Input> {
    let rest = session.rest();
    take_input_without_job(&mut session.mailbox, rest)
}

fn drain_inputs(mailbox: &mut AgentMailbox) -> Vec<Input> {
    let mut hand = mailbox.drain();
    let mut inputs = Vec::new();
    while matches!(hand.front(), Some(Unit::Input(_))) {
        if let Some((_, unit)) = hand.take(Then::Nothing, vec![]).unwrap() {
            inputs.push(single_input(unit));
        }
    }
    assert!(hand.front().is_none(), "a fixture expected only inputs");
    inputs
}

fn settle(session: &mut Agent, last: AgentOutcome) {
    let Next::Settled { stopped, owes } = session.mailbox.next(session.rest()) else {
        panic!("an empty job with no pending helpers settles")
    };
    session.settled(stopped, owes, Some(last));
}

fn leave_tool_owed(session: &mut Agent) {
    let log = &mut session.body.log;
    log.append_user("unfinished".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(
        genai::chat::ChatMessage::assistant(vec![genai::chat::ContentPart::ToolCall(ral_call(
            "owed", "pwd",
        ))]),
        None,
    )
    .unwrap();
}

fn wait_until(reason: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "{reason}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn reply(value: &str) -> Reply {
    Reply::tool_calls(vec![ral_call(
        "reply",
        &format!("exarch-agents `reply {value}"),
    )])
}

#[test]
fn an_ended_life_takes_nothing_and_announces_no_idle_state() {
    let session = Agent::for_test("system").unwrap();
    let _posted = session
        .handle()
        .command(crate::bus::Command::Read(crate::bus::Read::Context));
    session.recorder().fail_after(0);
    session.recorder().emit_or_end(Forensic::Error {
        text: "fail".into(),
    });
    let (emit, rx) = emitter(&session);
    let handle = session.handle();
    let _teardown = session.run(&emit);
    assert!(!handle.is_live());
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|signal| matches!(signal, Signal::Transient(_, Transient::State(_))))
    );
}

#[test]
fn failed_mandatory_repair_ends_the_child_not_its_parent() {
    let mut parent = Agent::for_test("system").unwrap();
    let mut child = parent.fresh_child().unwrap();
    let descendant = child.fresh_child().unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    leave_tool_owed(&mut child);
    child.recorder().fail_after(0);
    assert!(child.abort_unready().is_err());
    assert!(!child.is_ready());
    assert!(!child.handle().is_live());
    assert!(!descendant.handle().is_live());
    let _teardown = child.teardown();
    assert!(matches!(
        next_input(&mut parent),
        Some(Input::Child {
            status: ChildStatus::Failed(_),
            ..
        })
    ));
    assert!(parent.handle().is_live());
    assert!(parent.check_available().is_ok());
}

#[test]
fn a_recording_failure_is_announced_even_when_the_life_was_already_ended() {
    for ended in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child().unwrap();
        let handle = child.handle();
        take_task(&handle, &mut child.mailbox);
        let recorder = child.recorder();
        if ended {
            handle.end();
        }
        recorder.fail_after(0);
        let failure = recorder
            .emit(Forensic::Error {
                text: "late".into(),
            })
            .unwrap_err()
            .to_string();
        let (emit, rx) = emitter(&parent);
        let helper = launch_child(&mut parent, child, None, &emit);
        let failures = parent.body.nursery.join(helper.id());
        assert_eq!(failures, vec![failure.clone()]);
        let faults: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|signal| match signal {
                Signal::Transient(_, Transient::Fault { text }) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(faults, vec![failure]);
        assert!(matches!(
            next_input(&mut parent),
            Some(Input::Child {
                status: ChildStatus::Failed(_),
                ..
            })
        ));
        assert_eq!(
            handle.status().unwrap().report,
            None,
            "a failed append cannot manufacture a committed Status"
        );
    }
}

#[test]
fn ordinary_log_refusal_repairs_and_remains_usable() {
    let mut session = Agent::for_test("system").unwrap();
    leave_tool_owed(&mut session);
    let (emit, _rx) = emitter(&session);
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("refused while results owed".into()),
        &emit,
    );
    assert!(matches!(outcome, Err(Fault::Refused(_))));
    assert!(session.is_ready());
    assert!(session.handle().is_live());
    set_provider(
        &mut session,
        scripted("test-model", Script::new().then(reply("42"))),
    );
    assert!(matches!(
        human_exchange(&mut session, "now admissible", &emit),
        AgentOutcome::Replied
    ));
}

#[test]
fn stop_after_a_mid_job_pop_records_the_prompt_without_running_a_turn() {
    let mut session = Agent::for_test("system").unwrap();
    let (emit, rx) = emitter(&session);
    session.couple(&emit);
    let _prior = open_job(&mut session);
    let handle = session.handle();
    handle
        .steer("old".into(), Some("head preface".into()))
        .unwrap();
    handle.steer("fragment".into(), None).unwrap();
    let posts = handle.0.address.queued_posts();
    let _ = crate::bus::drain_records(&rx);
    let before = session.recorder().sync_count();
    let exchange = session.take_exchange().expect("human input");
    assert_eq!(session.recorder().sync_count(), before);
    let Signal::Commit(_, commit) = rx.try_recv().unwrap() else {
        panic!("one mid-job take-up line");
    };
    let line: Vec<_> = commit.records().iter().map(Recorded::value).collect();
    assert!(matches!(line.as_slice(), [
        Record::Control(Control::Taken { posts: taken }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, preface: Some(preface), .. }),
    ] if taken.iter().copied().eq(posts) && text == "old\nfragment" && preface == "head preface"));
    assert!(rx.try_recv().is_err());
    let job = session.handle().status().unwrap().job.unwrap();
    assert_eq!(session.handle().stop(job).unwrap(), Some(vec![]));
    session.handle().steer("fresh".into(), None).unwrap();
    assert!(matches!(
        session.exchange(&exchange, &emit),
        AgentOutcome::Cancelled
    ));
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert_eq!(session.handle().queued(), vec!["fresh"]);
    assert!(session.is_ready());
    let records = crate::bus::drain_records(&rx);
    assert!(
        !records
            .iter()
            .any(|record| matches!(record, Record::Transcript(Transcript::UserPrompt { .. })))
    );
    assert!(
        !records
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
    );
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::Cancelled)))
    );
}

#[test]
fn reply_is_refused_identically_for_every_conversing_root() {
    let mut root = trunk(false);
    let (emit, _rx) = emitter(&root);
    let refusal = "you converse with the human; you do not return";
    let result = root
        .ral(
            &SessionScope::default().child(),
            "exarch-agents `reply 1",
            5,
            &emit,
        )
        .text;
    assert!(result.contains(refusal), "{result}");
    let mut other =
        crate::agent::testkit::human_child(&root, Memory::Amnemon, Some("other".into())).unwrap();
    let result = other
        .ral(
            &SessionScope::default().child(),
            "exarch-agents `reply 1",
            5,
            &emit,
        )
        .text;
    assert!(result.contains(refusal), "{result}");
    assert!(
        !other
            .handle
            .0
            .address
            .transact(|txn| txn.mail().returns())
            .unwrap()
    );
}

#[test]
fn a_child_without_reply_is_renudged_then_publishes_failure_at_rest() {
    let parent = trunk(false);
    let mut child = parent.fresh_child().unwrap();
    let script = (0..4).fold(Script::new(), |script, _| {
        script.then(Reply::text("prose, no reply"))
    });
    set_provider(&mut child, scripted("test-model", script));
    let (emit, rx) = emitter(&child);
    let outcome = task_exchange(&mut child, "do the thing", &emit);
    assert!(
        matches!(&outcome, AgentOutcome::Failed(reason) if reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::NoReply))
    );
    settle(&mut child, outcome);
    assert!(
        matches!(child.handle().status().unwrap().report, Some(ChildStatus::Failed(reason)) if reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::NoReply))
    );
    assert!(child.is_ready());
    assert_eq!(
        crate::bus::drain_records(&rx)
            .iter()
            .filter(|record| matches!(record, Record::Forensic(Forensic::Nudge { .. })))
            .count(),
        3
    );
}

#[test]
fn provider_panic_is_recorded_and_the_next_prompt_still_deliberates() {
    let mut session = Agent::for_test("system").unwrap();
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new().then(Reply::panicking()).then(reply("42")),
        ),
    );
    let (emit, rx) = emitter(&session);
    let panicked = human_exchange(&mut session, "crash", &emit);
    assert!(
        matches!(&panicked, AgentOutcome::Failed(reason) if matches!(&reason, crate::record::ChildFailure::Panicked(text) if text.starts_with(WORKER_PANIC_PREFIX)))
    );
    assert!(session.is_ready());
    settle(&mut session, panicked);
    assert!(matches!(
        human_exchange(&mut session, "recover", &emit),
        AgentOutcome::Replied
    ));
    let recorded_panic = |record: &Record| {
        matches!(record,
            Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX)
        )
    };
    assert!(crate::bus::drain_records(&rx).iter().any(recorded_panic));
    assert!(
        crate::record::read_records(&session.log_dir().path().join(crate::record::RECORD))
            .unwrap()
            .iter()
            .any(recorded_panic)
    );
}

#[test]
fn pinned_state_reminder_reads_the_live_register_and_continues_the_prompt() {
    let mut session = Agent::for_test("system").unwrap();
    let (emit, rx) = emitter(&session);
    session.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "ship the reminder"]]]]"#,
        5,
        &emit,
    );
    assert!(
        session
            .pinned_digest()
            .unwrap()
            .contains("ship the reminder")
    );
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new().then(Reply::text("done")).then(reply("'x'")),
        ),
    );
    assert!(matches!(
        human_exchange(&mut session, "get on with it", &emit),
        AgentOutcome::Replied
    ));
    assert!(
        crate::bus::drain_records(&rx)
            .iter()
            .any(|record| matches!(record,
                Record::Forensic(Forensic::Nudge { cause, .. }) if cause == "pinned-state reminder"
            ))
    );
    let view = serde_json::to_string(&session.rendered_messages()).unwrap();
    assert!(
        view.contains("There is pinned state: ship the reminder"),
        "{view}"
    );
}

#[test]
fn pin_reminder_does_not_relivelock_a_conversing_root() {
    let mut session = trunk(false);
    let (emit, rx) = emitter(&session);
    session.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "keep going"]]]]"#,
        5,
        &emit,
    );
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::text("working"))
                .then(Reply::text("still working")),
        ),
    );
    let outcome = human_exchange(&mut session, "go", &emit);
    settle(&mut session, outcome);
    assert!(session.handle().status().unwrap().job.is_none());
    assert_eq!(
        crate::bus::drain_records(&rx)
            .iter()
            .filter(|record| matches!(record,
                Record::Forensic(Forensic::Nudge { cause, .. }) if cause == "pinned-state reminder"
            ))
            .count(),
        1
    );
}

#[test]
fn chat_trunk_never_nudges() {
    let mut session = chat_trunk();
    let (emit, rx) = emitter(&session);
    set_provider(
        &mut session,
        scripted("test-model", Script::new().then(Reply::empty())),
    );
    let outcome = human_exchange(&mut session, "hello", &emit);
    settle(&mut session, outcome);
    assert!(
        !crate::bus::drain_records(&rx)
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::Nudge { .. })))
    );
    let view = serde_json::to_string(&session.rendered_messages()).unwrap();
    assert!(view.contains("hello"));
    assert!(!view.contains("EXARCH_REMINDER"), "{view}");
}

fn refused_twice(resume_on_reset: bool, resets_in: Duration) -> Agent {
    let mut session = Agent::for_test_with(TestLaunch {
        resume_on_reset,
        ..TestLaunch::new("system")
    })
    .unwrap();
    for _ in 0..2 {
        session.record_failure(&ProviderError::Refused(Refusal::for_test(
            Limit::Allowance,
            Some(resets_in),
        )));
    }
    session
}

#[test]
fn resume_rebooks_on_one_line_and_one_sync_each_time() {
    let mut session = Agent::for_test("system").unwrap();
    let (emit, rx) = emitter(&session);
    session.couple(&emit);
    assert!(matches!(rx.try_recv().unwrap(), Signal::Synced { .. }));
    let recorder = session.recorder();
    let now = jiff::Timestamp::now();
    let mut booking = None;
    for hours in [5, 6] {
        let at = now.checked_add(Duration::from_hours(hours)).unwrap();
        let before = recorder.sync_count();
        session.resume_at(at, Limit::Allowance);
        assert_eq!(recorder.sync_count() - before, 1);
        let Signal::Commit(_, commit) = rx.try_recv().unwrap() else {
            panic!("one resume booking line");
        };
        let line: Vec<_> = commit.records().iter().map(Recorded::value).collect();
        assert!(
            matches!(line.as_slice(), [
            Record::Control(Control::Scheduled { label, schedule }),
            Record::Forensic(Forensic::SystemNote { text }),
        ] if label == RESUME_LABEL && schedule.origin == ScheduleOrigin::ProviderReset
            && schedule.next_unix_ms == u64::try_from(at.as_millisecond()).unwrap()
            && schedule.fires == 0 && text.contains("resuming")),
            "{line:?}"
        );
        assert!(
            matches!(rx.try_recv().unwrap(), Signal::Synced { through, .. } if through == commit.number())
        );
        assert!(rx.try_recv().is_err(), "no Unscheduled or separate note");
        let booked = *booking.get_or_insert_with(|| commit.number());
        session
            .mailbox
            .transact(|txn| {
                assert_eq!(txn.schedules().booked(RESUME_LABEL), Some(booked));
                assert_eq!(txn.schedules().iter().count(), 1);
            })
            .unwrap();
    }
}

#[test]
fn settling_and_parking_cost_one_sync_with_or_without_a_report() {
    for reports in [false, true] {
        let parent = trunk(false);
        let mut session = if reports {
            let mut child = parent.fresh_child().unwrap();
            take_task(&child.handle(), &mut child.mailbox);
            child
        } else {
            trunk(false)
        };
        let _exchange = open_job(&mut session);
        let recorder = session.recorder();
        recorder.sync().unwrap();
        let before = recorder.sync_count();
        let handle = session.handle();
        let (emit, rx) = emitter(&session);
        let owner = std::thread::spawn(move || session.run(&emit));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut signals = Vec::new();
        let mut syncs = 0;
        while let Ok(signal) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            syncs += usize::from(matches!(signal, Signal::Synced { .. }));
            if !matches!(signal, Signal::Transient(..)) {
                signals.push(signal);
            }
            if syncs == 2 {
                break;
            }
        }
        handle.end();
        assert_eq!(owner.join().unwrap().failures, [] as [String; 0]);
        assert_eq!(syncs, 2, "expected the rest sync before ending the agent");
        signals.extend(
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter(|signal| !matches!(signal, Signal::Transient(..))),
        );
        let [
            Signal::Synced {
                through: initial, ..
            },
            Signal::Commit(_, settled),
            tail @ ..,
            Signal::Commit(_, ended),
        ] = signals.as_slice()
        else {
            panic!("expected the initial watermark, settlement, rest sync, and session end");
        };
        assert_eq!(settled.number(), initial + 1);
        assert!(matches!(
            settled.records().first.value(),
            Record::Control(Control::JobSettled { stopped: false, .. })
        ));
        assert!(settled.records().rest.is_empty());
        let through = if reports {
            let [Signal::Commit(_, report), Signal::Synced { through, .. }] = tail else {
                panic!("expected one report, then one sync");
            };
            assert!(matches!(
                report.records().first.value(),
                Record::Control(Control::Status {
                    status: ChildStatus::Failed(ChildFailure::Cause(HelperFailure::NoReply))
                })
            ));
            assert!(report.records().rest.is_empty());
            assert_eq!(report.number(), settled.number() + 1);
            *through
        } else {
            let [Signal::Synced { through, .. }] = tail else {
                panic!("expected settlement followed only by the rest sync");
            };
            *through
        };
        assert_eq!(through, settled.number() + u64::from(reports));
        assert_eq!(ended.number(), through + 1);
        assert!(matches!(
            ended.records().first.value(),
            Record::Forensic(Forensic::SessionEnded)
        ));
        assert!(ended.records().rest.is_empty());
        assert_eq!(recorder.sync_count() - before, 1);
    }
}

#[test]
fn only_a_resuming_root_arms_a_resume_past_the_in_place_wait() {
    let armed = |resumes, delay| {
        !crate::agent::testkit::schedules(&refused_twice(resumes, delay)).is_empty()
    };
    assert!(!armed(false, Duration::from_hours(5)));
    assert!(!armed(true, Duration::from_secs(5)));
}

#[test]
fn ready_workers_and_non_done_surfaces_are_admitted_but_stale_batches_are_not() {
    use crate::card::testkit::card_value;
    use ral_core::fact::WorkerState;
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
    let mut session = trunk(false);
    let (emit, _rx) = emitter(&session);
    let stale = session.generation();
    session.clear().unwrap();
    let (tail, done) = crate::shell_eval::surface::deferred(&[card_value(vec![])]);
    session.mailbox.address().post_surface(stale, done, tail);
    assert!(!session.mailbox.has_input());
    let result = session.ral(
        &SessionScope::default().child(),
        "let h = spawn \"ready-job\" { 42 }",
        10,
        &emit,
    );
    assert!(!result.failed, "{}", result.text);
    wait_until("worker did not become ready", || {
        session
            .engine()
            .read(|transport| transport.workers())
            .unwrap()
            .iter()
            .any(|worker| matches!(worker.state, WorkerState::Ready(_)))
    });
    let worker = session
        .engine()
        .read(|transport| transport.workers())
        .unwrap()
        .into_iter()
        .find(|worker| worker.title == "ready-job" && matches!(worker.state, WorkerState::Ready(_)))
        .expect("the ready worker is visible");
    let batch = || Input::Surface {
        done: Some(DoneEvent {
            id: WorkerId(worker.id),
            title: "ready-job".into(),
            elapsed_ms: 5,
            outcome: Done::Ok(()),
        }),
    };
    let prompt = session.prompt_for_input(&batch()).unwrap();
    assert!(
        prompt
            .text
            .contains("If you kept its handle and the result is still unclaimed, `await $h`"),
        "{}",
        prompt.text
    );
    let prompt = session
        .prompt_for_input(&Input::Surface { done: None })
        .unwrap();
    assert!(prompt.text.contains("errand finished."), "{}", prompt.text);
    session.engine().transport().disconnect(Disconnect::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    ));
    assert!(session.prompt_for_input(&batch()).is_none());
    assert!(session.handle().is_live());
}

#[test]
fn a_returning_agent_waits_for_armed_schedules_and_reports_clear_them() {
    let mut parent = Agent::for_test_with(TestLaunch {
        allow_schedule: true,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    crate::agent::testkit::schedule(
        &mut child,
        Trigger::After(Duration::from_hours(2)),
        "continue".into(),
        "continuation".into(),
    );
    assert!(!crate::agent::testkit::schedules(&child).is_empty());
    assert!(child.handle().status().unwrap().owes);
    assert!(!child.rest().pending);
    assert!(!child.mailbox.has_input());
    assert!(child.mailbox.drain().front().is_none());
    let child_handle = child.handle();
    let _child_timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
        child_handle.end();
    });
    let (emit, rx) = emitter(&child);
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new().then(Reply::text("wait for the schedule")),
        ),
    );
    let _outcome = human_exchange(&mut child, "work", &emit);
    let records = crate::bus::drain_records(&rx);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
            .count(),
        1
    );
    assert!(!records.iter().any(|record| matches!(
        record,
        Record::Forensic(Forensic::Nudge { .. })
            | Record::Control(crate::record::Control::Status { .. })
    )));
    assert!(child.handle().status().unwrap().owes);
    assert!(!crate::agent::testkit::schedules(&child).is_empty());
    child.report(ChildStatus::Replied(FOValue::Unit));
    assert!(crate::agent::testkit::schedules(&child).is_empty());
    assert!(!child.handle().status().unwrap().owes);
    let parent_handle = parent.handle();
    let _parent_timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
        parent_handle.end();
    });
    let input = next_input(&mut parent).expect("the child's explicit report");
    assert!(matches!(
        input,
        Input::Child { id, status: ChildStatus::Replied(FOValue::Unit), .. }
            if id == child.id()
    ));
    assert!(parent.mailbox.drain().front().is_none());
}

#[test]
fn a_grandchild_report_wakes_a_reported_child_without_nudging_it() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    child.report(ChildStatus::Replied(FOValue::Unit));
    assert_eq!(drain_inputs(&mut parent.mailbox).len(), 1);
    let child_handle = child.handle();
    let _child_timeout = ral_core::process::arm_callback(Duration::from_secs(10), move || {
        child_handle.end();
    });
    let (emit, rx) = emitter(&child);
    let mut grandchild = test_agent(
        &child.fleet,
        TestAgentSpec::child("grandchild", &child.handle(), child.mailbox.home().child()),
    )
    .unwrap();
    let handle = (*grandchild).clone();
    take_task(&handle, &mut grandchild.mailbox);
    child.body.nursery.adopt(
        handle.clone(),
        crate::agent::nursery::Joined::new(std::thread::spawn(move || {
            wait_until("grandchild ended", || !grandchild.is_live());
            drop(grandchild);
            Teardown { failures: vec![] }
        })),
    );
    assert!(child.rest().pending);
    handle.report(ChildStatus::Replied(FOValue::Unit)).unwrap();
    assert!(!handle.status().unwrap().owes);
    assert!(!child.rest().pending);
    child.couple(&emit);
    let exchange = child.take_exchange().expect("grandchild report");
    assert!(!child.handle().status().unwrap().owes);
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new().then(Reply::text("noted the helper report")),
        ),
    );
    let outcome = child.exchange(&exchange, &emit);
    settle(&mut child, outcome);
    let records = crate::bus::drain_records(&rx);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
            .count(),
        1
    );
    assert!(!records.iter().any(|record| matches!(
        record,
        Record::Forensic(Forensic::Nudge { .. })
            | Record::Control(crate::record::Control::Status { .. })
    )));
    assert!(!child.handle().status().unwrap().owes);
    assert!(!child.handle().status().unwrap().working());
    assert!(matches!(
        child.handle().status().unwrap().report,
        Some(ChildStatus::Replied(FOValue::Unit))
    ));
    assert!(parent.mailbox.drain().front().is_none());
    let failures = child.body.nursery.dismiss_all();
    assert_eq!(failures, Vec::<String>::new());
    assert!(!child.rest().pending);
}

mod dispatch;
mod lifecycle;
mod probe;

#[test]
fn a_failed_status_append_delivers_one_terminal_failure_only_when_owed() {
    for owed in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child().unwrap();
        let handle = child.handle();
        take_task(&handle, &mut child.mailbox);
        if !owed {
            handle.report(ChildStatus::Replied(FOValue::Unit)).unwrap();
            assert_eq!(drain_inputs(&mut parent.mailbox).len(), 1);
        }
        handle.steer("unread local input".into(), None).unwrap();
        crate::agent::testkit::schedule(
            &mut child,
            crate::schedule::Trigger::After(Duration::from_hours(1)),
            "later".into(),
            "later".into(),
        );
        let before = handle.status().unwrap();
        assert_eq!(before.owes, owed);
        let pending = handle.0.address.queued_posts();
        let recorder = child.recorder();
        let bytes = child.log_dir().read(crate::record::RECORD).unwrap();
        recorder.fail_after(0);
        let failure = handle
            .report(ChildStatus::Replied(FOValue::Unit))
            .unwrap_err();
        let after = handle.status().unwrap();
        assert_eq!(after.report, before.report);
        assert_eq!(after.owes, before.owes);
        assert_eq!(after.job, before.job);
        assert_eq!(after.selected, before.selected);
        assert_eq!(handle.0.address.queued_posts(), pending);
        assert_eq!(crate::agent::testkit::schedules(&child).len(), 1);
        assert_eq!(child.log_dir().read(crate::record::RECORD).unwrap(), bytes);
        let _teardown = child.teardown();
        assert!(handle.report(ChildStatus::Stopped).is_err());
        let notices = drain_inputs(&mut parent.mailbox);
        assert_eq!(notices.len(), usize::from(owed));
        if owed {
            assert!(matches!(&notices[..], [Input::Child {
                id, status: ChildStatus::Failed(reason), ..
            }] if *id == handle.id() && reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(failure.failure()))));
        }
        assert!(parent.handle().is_live());
        assert!(parent.check_available().is_ok());
    }
}

#[test]
fn a_poison_report_then_owner_teardown_delivers_only_one_failure() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child().unwrap();
    let handle = child.handle();
    take_task(&handle, &mut child.mailbox);
    let engine = std::sync::Arc::clone(child.engine().identity());
    let _exchange = open_job(&mut parent);
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _result = handle
                .0
                .address
                .transact(|_| panic!("poison before reporting"));
        }))
        .is_err()
    );
    let failure = handle
        .report(ChildStatus::Replied(FOValue::Unit))
        .unwrap_err();
    let _teardown = child.teardown();
    assert!(engine.session_ended().unwrap().is_some());
    assert!(!handle.is_live());
    assert!(handle.report(ChildStatus::Stopped).is_err());
    let notices = drain_inputs(&mut parent.mailbox);
    assert!(matches!(&notices[..], [Input::Child {
        id, status: ChildStatus::Failed(reason), ..
    }] if *id == handle.id() && reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(failure.failure()))));
    assert!(matches!(
        parent.mailbox.next(parent.rest()),
        Next::Settled { stopped: false, .. }
    ));
    assert!(parent.mailbox.drain().front().is_none());
}

#[test]
fn cell_poison_does_not_replace_an_earlier_recording_failure() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child().unwrap();
    let handle = child.handle();
    take_task(&handle, &mut child.mailbox);
    let recorder = child.recorder();
    recorder.fail_after(0);
    let first_failure = recorder
        .emit(Display::Answer {
            text: "lost".into(),
        })
        .unwrap_err();
    let first = first_failure.to_string();
    assert!(first.starts_with("recording to "));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _result = handle
                .0
                .address
                .transact(|_| panic!("poison after recording failed"));
        }))
        .is_err()
    );
    assert_eq!(handle.status().err().unwrap().to_string(), first);
    assert_eq!(
        handle.report(ChildStatus::Stopped).unwrap_err().to_string(),
        first
    );
    let _teardown = child.teardown();
    assert!(
        matches!(&drain_inputs(&mut parent.mailbox)[..], [Input::Child {
        status: ChildStatus::Failed(reason), ..
    }] if reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(first_failure.failure())))
    );
    assert_eq!(recorder.check_available().unwrap_err().to_string(), first);
}

#[test]
fn an_exchange_ends_with_its_owner_s_mark_whatever_its_outcome() {
    let mut session = Agent::for_test("system").unwrap();
    set_provider(
        &mut session,
        scripted("test-model", Script::new().then(Reply::panicking())),
    );
    let (emit, rx) = emitter(&session);
    let handle = session.handle();
    handle.steer("crash".into(), None).unwrap();
    let owner = std::thread::spawn(move || session.run(&emit));
    let mut prompted = false;
    loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the exchange ends")
        {
            Signal::Commit(_, commit) => {
                prompted |= commit.records().iter().any(|record| {
                    matches!(
                        record.value(),
                        Record::Transcript(Transcript::UserPrompt { .. })
                    )
                });
            }
            Signal::Transient(_, Transient::ExchangeEnded) => break,
            _ => {}
        }
    }
    assert!(prompted, "the mark follows the exchange's prompt");
    handle.end();
    drop(owner.join().unwrap());
}
