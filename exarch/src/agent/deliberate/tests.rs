#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod scripted;
mod unoffered;

use super::*;
use crate::agent::gauge::{EVICT_THRESHOLD, Measure};
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::testkit::*;
use crate::bus::{Command, Input, Next, Rest};
use crate::provider::scripted::{Reply, Script};
use crate::record::{ChildStatus, Commit, Display, Publish, Record, Transcript};
use genai::chat::ChatRole;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::process::{CancelCause, SessionScope};
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use ral_core::{Shell, Value};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

fn commits(session: &Agent) -> Vec<Commit> {
    session
        .recorder()
        .reader()
        .since(None)
        .unwrap()
        .2
        .collect::<Result<_, _>>()
        .unwrap()
}

fn line(commit: &Commit) -> Vec<&Record> {
    commit
        .records()
        .iter()
        .map(crate::record::Recorded::value)
        .collect()
}

fn open_for_drain(session: &mut Agent) -> crate::bus::Lease {
    session.handle().steer("open".into(), None).unwrap();
    let (input, exchange) = take_job(&mut session.mailbox, Rest { pending: false }).unwrap();
    assert!(matches!(input, Input::Human { .. }));
    exchange
}

fn take_posted_command(session: &mut Agent, emit: &Emitter) {
    let rest = session.rest();
    let recorder = session.recorder();
    let Next::Hand(mut hand) = session.mailbox.next(rest) else {
        panic!("the next item is a command");
    };
    let rewrite = take_command(
        &mut hand,
        &mut session.body,
        &session.state,
        &session.fleet,
        &session.handle,
        &recorder,
        emit,
    )
    .unwrap();
    assert!(rewrite.is_none());
}

// The first sync sees TurnStarted; its original recording failure surfaces as
// Unavailable and ends the home.
#[test]
fn turn_started_precedes_the_first_sync_and_a_sync_failure_ends_the_life() {
    let mut session = Agent::for_test("system").unwrap();
    set_provider(&mut session, scripted("never consumed", Script::new()));
    session.handle().steer("request".into(), None).unwrap();
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let observed = recorder.clone();
    recorder.before_sync(move || {
        let records = observed
            .reader()
            .since(None)
            .unwrap()
            .2
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let [.., take, started] = records.as_slice() else {
            panic!("take-up and request precede S1");
        };
        assert!(matches!(line(take).as_slice(), [
            Record::Control(crate::record::Control::JobOpened),
            Record::Control(crate::record::Control::Taken { .. }),
            Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, .. }),
        ] if text == "request"));
        assert!(matches!(
            line(started).as_slice(),
            [Record::Forensic(Forensic::TurnStarted { .. })]
        ));
        Err(std::io::Error::other("request sync failed"))
    });
    let (emit, _) = crate::bus::dummy_emitter();
    let exchange = session.take_exchange().expect("prompt is taken before S1");
    let result = session.deliberate(&exchange, &emit);
    assert!(
        matches!(result, Err(Fault::Unavailable(ref failure)) if failure.to_string().contains("request sync failed"))
    );
    assert_eq!(recorder.sync_count() - before, 1);
    assert!(!session.handle().is_live());
}

#[test]
fn public_deliberate_refuses_a_display_first_recording_failure_before_any_request() {
    let mut session = Agent::for_test("system").unwrap();
    set_provider(&mut session, scripted("must not be called", Script::new()));
    let recorder = session.recorder();
    let before = session.rendered_messages();
    recorder.fail_after(7);
    recorder
        .emit(Display::Answer {
            text: "display was first".into(),
        })
        .unwrap_err();
    let bytes = session.log_dir().read("record.jsonl").unwrap();
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let result = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("refused".into()),
        &emit,
    );
    assert!(matches!(result, Err(Fault::Unavailable(_))), "{result:?}");
    assert!(!session.is_ready());
    assert!(!session.handle().is_live());
    assert_eq!(
        serde_json::to_value(session.rendered_messages()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    assert_eq!(session.log_dir().read("record.jsonl").unwrap(), bytes);
}

#[test]
fn a_completion_append_failure_stops_the_batch_and_the_next_model_request() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let recorder = session.recorder();
    let writer = recorder.clone();
    T2_ARRIVAL.set(Some(Box::new(move || writer.fail_after(17))));
    let ran_second = Arc::new(AtomicBool::new(false));
    let ran = ran_second.clone();
    T2_CANCEL.set(Some(Box::new(move || ran.store(true, Ordering::Release))));
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("first", "t2-arrive"),
                ral_call("second", "t2-cancel-now"),
            ]))
            .then(Reply::panicking()),
    );
    set_provider(&mut session, provider);
    let before = recorder.sync_count();
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let result = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("run both".into()),
        &emit,
    );
    let _ = T2_CANCEL.take();
    let Err(Fault::Unavailable(failure)) = result else {
        panic!("the completion must fail as recording, got {result:?}")
    };
    assert_eq!(
        failure.failure(),
        recorder.check_available().unwrap_err().failure()
    );
    assert_eq!(recorder.sync_count() - before, 2, "one S1 and one S2");
    assert!(!ran_second.load(Ordering::Acquire));
    let context = session.body.log.context();
    assert_eq!(
        context.pending_calls().collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(
        context.in_flight().is_some(),
        "the first call was not completed"
    );
    assert!(!session.handle().is_live());
    let records =
        crate::record::read_records(&session.log_dir().path().join("record.jsonl")).unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
            .count(),
        1
    );
    let dispatches: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::ToolDispatched { id }) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(dispatches, ["first"]);
    assert!(!records.iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::ToolResult(_)) | Record::Display(Display::Verdict { .. })
    )));
}

thread_local! {
    static T2_CANCEL: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static T2_QUEUE: std::cell::RefCell<Option<crate::agent::AgentHandle>> = const { std::cell::RefCell::new(None) };
    static T2_ARRIVAL: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn builtin_t2_cancel_now(
    _args: &[Value],
    _mooring: &Mooring,
    _shell: &mut Shell,
) -> Settled<Value> {
    if let Some(cancel) = T2_CANCEL.take() {
        cancel();
    }
    Ok(Value::UNIT)
}

fn scheme_t2_cancel_now(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn builtin_t2_queue_prompt(
    _args: &[Value],
    _mooring: &Mooring,
    _shell: &mut Shell,
) -> Settled<Value> {
    T2_QUEUE.with(|cell| {
        if let Some(handle) = cell.borrow().as_ref() {
            handle.steer("queued prompt".into(), None).unwrap();
        }
    });
    Ok(Value::UNIT)
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn builtin_t2_queue_read(
    _args: &[Value],
    _mooring: &Mooring,
    _shell: &mut Shell,
) -> Settled<Value> {
    T2_QUEUE.with(|cell| {
        if let Some(handle) = cell.borrow().as_ref() {
            let _posted = handle.command(Command::Read(crate::bus::Read::Resources));
        }
    });
    Ok(Value::UNIT)
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn builtin_t2_arrive(_args: &[Value], _mooring: &Mooring, _shell: &mut Shell) -> Settled<Value> {
    if let Some(arrive) = T2_ARRIVAL.take() {
        arrive();
    }
    Ok(Value::UNIT)
}

static T2_CANCEL_BUILTINS_ARR: [BuiltinEntry; 4] = [
    BuiltinEntry::new(
        Cow::Borrowed("t2-arrive"),
        scheme_t2_cancel_now,
        "test-only: deliver input during a tool batch.",
        BuiltinBody::Static(builtin_t2_arrive),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("t2-cancel-now"),
        scheme_t2_cancel_now,
        "test-only: cancel this exchange.",
        BuiltinBody::Static(builtin_t2_cancel_now),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("t2-queue-prompt"),
        scheme_t2_cancel_now,
        "test-only: queue a human prompt.",
        BuiltinBody::Static(builtin_t2_queue_prompt),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("t2-queue-read"),
        scheme_t2_cancel_now,
        "test-only: queue a resources read.",
        BuiltinBody::Static(builtin_t2_queue_read),
    ),
];
static T2_CANCEL_BUILTINS: &[BuiltinEntry] = &T2_CANCEL_BUILTINS_ARR;

#[test]
fn stop_after_the_first_steering_recalls_the_remaining_human_input() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let handle = session.handle();
    handle.steer("go".into(), None).unwrap();
    let exchange = session.take_exchange().unwrap();
    let job = handle.status().unwrap().job.unwrap();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let stop_handle = handle.clone();
    super::AFTER_STEERING.set(Some(Box::new(move || {
        assert_eq!(stop_handle.stop(job).unwrap(), Some(vec!["second".into()]));
        stop_handle.steer("fresh".into(), None).unwrap();
    })));
    T2_ARRIVAL.set(Some(Box::new(move || {
        handle.steer("first".into(), None).unwrap();
        handle
            .command(Command::Read(crate::bus::Read::Resources))
            .unwrap();
        handle.steer("second".into(), None).unwrap();
    })));
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::tool_calls(vec![ral_call("one", "t2-arrive")])),
    );
    set_provider(&mut session, provider);
    let outcome = session.deliberate(&exchange, &emit).unwrap();
    assert!(matches!(outcome, Outcome::Cancelled));
    assert!(exchange.is_cancelled());
    assert!(session.is_ready());
    assert_eq!(session.handle().queued(), ["/resources", "fresh"]);
    let records = crate::bus::drain_records(&rx);
    let humans: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::Steering {
                text,
                voice: Voice::Human,
                ..
            }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(humans, ["first"]);
    assert_eq!(
        records
            .iter()
            .filter(|r| matches!(r, Record::Forensic(Forensic::TurnStarted { .. })))
            .count(),
        1
    );
}

#[test]
fn sub_agent_returns_through_reply() {
    let mut parent = trunk(false);
    let exchange = open_for_drain(&mut parent);
    let job = parent.handle().status().unwrap().job;
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    take_task(&child.handle(), &mut child.mailbox);
    parent.body.nursery.adopt(
        child.handle(),
        Joined::new(std::thread::spawn(|| Teardown { failures: vec![] })),
    );
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::tool_calls(vec![ral_call(
            "r1",
            "exarch-agents `reply #'# Report\nline one\nline two'#",
        )])),
    );
    set_provider(&mut child, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, child.id());
    let outcome = child.deliberate_with_prompt(
        &child.mailbox.home().child(),
        Prompt::human("write a report".into()),
        &emit,
    );
    assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
    assert_eq!(
        child.handle().status().unwrap().report,
        Some(ChildStatus::Replied(FOValue::String {
            value: "# Report\nline one\nline two".into(),
        }))
    );
    assert!(!child.handle().status().unwrap().owes);
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, parent.id());
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("take-report", "1")]))
            .then(Reply::text("acknowledged")),
    );
    set_provider(&mut parent, provider);
    let outcome =
        parent.deliberate_with_prompt(&exchange, Prompt::human("parent task".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        parent.handle().status().unwrap().job,
        job,
        "a report is taken up in the same job"
    );
    let messages = serde_json::to_string(&parent.rendered_messages()).unwrap();
    assert!(messages.contains("agent 'helper' replied"), "{messages}");
    assert_eq!(
        crate::bus::drain_records(&rx)
            .iter()
            .filter(|record| matches!(record,
                Record::Display(Display::SubagentDone { name, .. }) if name == "helper"
            ))
            .count(),
        1
    );
    assert!(child.is_ready());
}

#[test]
fn reply_preserves_live_descendants_and_queued_input() {
    let parent = Agent::for_test("system").unwrap();
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    let direct = test_agent(
        &child.fleet,
        TestAgentSpec::child("direct", &child.handle(), child.mailbox.home().child()),
    )
    .unwrap();
    let grandchild = test_agent(
        &child.fleet,
        TestAgentSpec::child("grandchild", &direct, direct.mailbox.home().child()),
    )
    .unwrap();
    let sibling = test_agent(
        &child.fleet,
        TestAgentSpec::child("sibling", &parent.handle(), parent.mailbox.home().child()),
    )
    .unwrap();
    child.handle().steer("next task".into(), None).unwrap();
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::tool_calls(vec![ral_call(
            "r1",
            "exarch-agents `reply 'done'",
        )])),
    );
    set_provider(&mut child, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, child.id());
    assert!(matches!(
        child.deliberate_with_prompt(
            &child.mailbox.home().child(),
            Prompt::human("return early".into()),
            &emit
        ),
        Ok(Outcome::Replied)
    ));
    assert!(direct.is_live());
    assert!(grandchild.is_live());
    assert!(sibling.is_live());
    assert_eq!(child.handle().queued(), ["next task"]);
    assert_eq!(
        child.handle().status().unwrap().report,
        Some(ChildStatus::Replied(FOValue::String {
            value: "done".into()
        }))
    );
}

#[test]
fn steering_typed_during_a_tool_batch_is_committed_between_results_and_reply() {
    let mut session = Agent::for_test("system").unwrap();
    let exchange = open_for_drain(&mut session);
    session
        .handle()
        .steer("actually, stop after this".into(), None)
        .unwrap();
    session.handle().steer("and report".into(), None).unwrap();
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("c1", "let steer_x = 1")]))
            .then(Reply::text("ok")),
    );
    set_provider(&mut session, provider);
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let ms = session.rendered_messages();
    assert_eq!(
        ms.iter().map(|m| m.role.clone()).collect::<Vec<_>>(),
        vec![
            ChatRole::User,
            ChatRole::Assistant,
            ChatRole::Tool,
            ChatRole::User,
            ChatRole::Assistant
        ]
    );
    assert_eq!(
        ms[3].content.first_text(),
        Some("actually, stop after this\nand report")
    );
    assert!(crate::bus::drain_records(&rx).into_iter().any(|r| matches!(r,
        Record::Transcript(Transcript::Steering { text, voice: Voice::Human, .. }) if text.contains("and report")
    )));
    assert!(session.is_ready());
}

#[test]
fn steering_context_and_hatch_take_in_order_between_requests() {
    use crate::bus::{Read, Signal};
    use crate::record::context::Context;
    use crate::record::{Control, Memory, PostId, Recorded};

    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    ral_call("arrival", "t2-arrive"),
                    ral_call("last", "2"),
                ]))
                .then(Reply::text("finished")),
        ),
    );
    let handle = session.handle();
    handle.steer("start".into(), None).unwrap();
    let exchange = session.take_exchange().unwrap();
    T2_ARRIVAL.set(Some(Box::new(move || {
        handle.steer("first".into(), None).unwrap();
        handle.command(Command::Read(Read::Context)).unwrap();
        handle.steer("second".into(), None).unwrap();
        handle
            .command(Command::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name: Some("walk-child".into()),
            }))
            .unwrap();
        handle.steer("third".into(), None).unwrap();
    })));
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let generation = session.generation();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate(&exchange, &emit);
    session
        .fleet
        .registry
        .resolve("walk-child")
        .expect("the hatch starts a root")
        .end();
    assert_eq!(session.fleet.join_children(), [] as [String; 0]);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        recorder.sync_count() - before,
        9,
        "two S1s, two S2s, and five ingress syncs"
    );
    assert_eq!(session.generation(), generation);
    assert!(!session.mailbox.has_input());

    let durable = commits(&session);
    assert_eq!(dispatch_ids(&durable), ["arrival", "last"]);
    let posts: Vec<_> = durable
        .iter()
        .filter_map(|commit| match commit.records().first.value() {
            Record::Control(Control::Posted(post)) if post.text != "start" => {
                Some(PostId::of(commit))
            }
            _ => None,
        })
        .collect();
    let [first, read, second, hatch, third] = posts.as_slice() else {
        panic!("five posts arrived during the batch: {posts:?}");
    };
    assert_eq!(
        durable
            .iter()
            .flat_map(Commit::records)
            .filter(|record| matches!(
                record.value(),
                Record::Transcript(Transcript::UserPrompt { .. })
            ))
            .count(),
        1
    );
    let walk: Vec<_> = durable
        .iter()
        .skip_while(|commit| {
            !commit.records().iter().any(|record| {
                matches!(record.value(),
                    Record::Transcript(Transcript::ToolResult(result)) if result.id == "last"
                )
            })
        })
        .skip(1)
        .take_while(|commit| {
            !matches!(
                commit.records().first.value(),
                Record::Forensic(Forensic::TurnStarted { .. })
            )
        })
        .collect();
    let [
        steer1,
        survey,
        steer2,
        take_hatch,
        call,
        verdict,
        note,
        steer3,
    ] = walk.as_slice()
    else {
        panic!("unexpected lines in the steering walk: {walk:?}");
    };
    for (commit, post, expected) in [
        (steer1, first, "first"),
        (steer2, second, "second"),
        (steer3, third, "third"),
    ] {
        assert!(matches!(line(commit).as_slice(), [
            Record::Control(Control::Taken { posts }),
            Record::Transcript(Transcript::Steering { text, voice: Voice::Human, .. }),
        ] if posts.iter().eq([post]) && text == expected));
    }
    let survey_line = line(survey);
    let [
        Record::Control(Control::Taken { posts }),
        Record::Display(Display::Context { rows }),
    ] = survey_line.as_slice()
    else {
        panic!("the survey belongs to the read's take: {survey_line:?}");
    };
    assert!(posts.iter().eq([read]));
    let mut prefix = Context::new(session.id(), session.fleet.launch.sessions_root.clone());
    for commit in durable
        .iter()
        .take_while(|commit| commit.number() < survey.number())
    {
        for record in commit.records() {
            if let Record::Transcript(transcript) = record.value() {
                prefix
                    .step_live(Recorded::new(
                        record.locus().clone(),
                        record.at_unix_ms(),
                        transcript.clone(),
                    ))
                    .unwrap();
            }
        }
    }
    assert_eq!(
        rows.as_slice(),
        prefix.context_survey().rows,
        "the read sees only the first steering line"
    );
    assert!(
        matches!(line(take_hatch).as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().eq([hatch]))
    );
    assert!(
        matches!(line(call).as_slice(), [Record::Display(Display::ToolCall { tool, .. })] if tool == "/new")
    );
    assert!(matches!(
        line(verdict).as_slice(),
        [Record::Display(Display::Verdict { .. })]
    ));
    assert!(
        matches!(line(note).as_slice(), [Record::Forensic(Forensic::SystemNote { text })] if text.contains("session walk-child opened"))
    );
    let signals: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let root_commit =
        |number| {
            signals.iter().position(|signal| matches!(signal,
        Signal::Commit(id, commit) if *id == session.id() && commit.number() == number
    )).unwrap()
        };
    let birth = signals
        .iter()
        .position(|signal| matches!(signal, Signal::Born(_, born) if born.name == "walk-child"))
        .unwrap();
    assert!(root_commit(call.number()) < birth && birth < root_commit(verdict.number()));
}

#[test]
fn pressure_rides_the_steering_channel_once_per_excursion() {
    use crate::agent::gauge::PRESSURE_THRESHOLD_FALLBACK;
    const EXCHANGES: usize = 6;
    let mut session = Agent::for_test("system").unwrap();
    {
        let log = &mut session.body.log;
        let bulk = "x".repeat(
            usize::midpoint(PRESSURE_THRESHOLD_FALLBACK, EVICT_THRESHOLD) / (EXCHANGES * 2),
        );
        for _ in 0..EXCHANGES {
            log.append_user(bulk.clone(), None, Voice::Human, None)
                .unwrap();
            log.append_assistant(genai::chat::ChatMessage::assistant(bulk.clone()), None)
                .unwrap();
        }
    }
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call(
                "c1",
                "let pressure_a = 1",
            )]))
            .then(Reply::tool_calls(vec![ral_call(
                "c2",
                "let pressure_b = 2",
            )]))
            .then(Reply::text("noted")),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("go".into()),
        &emit,
    );
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let reminders: Vec<String> = session
        .rendered_messages()
        .into_iter()
        .filter_map(|m| m.content.first_text().map(str::to_string))
        .filter(|text| text.contains("Context pressure"))
        .collect();
    assert_eq!(reminders.len(), 1, "{reminders:?}");
}

#[test]
fn provider_error_mid_deliberation_does_not_wedge_session() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("c1", "let x12_a = 7")]))
            .then(Reply::error(ProviderError::stream_ended_without_end(
                "test-service",
                "test-model",
            )))
            .then(Reply::text("ok")),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let first = session.deliberate_with_prompt(
        &session.mailbox.home().child(),
        Prompt::human("first exchange".into()),
        &emit,
    );
    assert!(matches!(first, Err(Fault::Provider(_))), "{first:?}");
    assert!(session.is_ready());
    let second = session.deliberate_with_prompt(
        &session.mailbox.home().child(),
        Prompt::human("second exchange after error".into()),
        &emit,
    );
    assert!(matches!(second, Ok(Outcome::Complete)), "{second:?}");
    assert!(scope_has(&mut session, "x12_a"));
}

fn overflow_context(session: &mut Agent) {
    let log = &mut session.body.log;
    for i in 0..4 {
        log.append_user(
            if i == 0 {
                "OLDEST".into()
            } else {
                "x".repeat(1000)
            },
            None,
            Voice::Human,
            None,
        )
        .unwrap();
        log.append_assistant(genai::chat::ChatMessage::assistant("y".repeat(1000)), None)
            .unwrap();
    }
}

fn overflow() -> Reply {
    Reply::error(ProviderError::Overflow {
        model: "test-model".into(),
        provider: None,
        sent: Some(250_015),
        limit: Some(250_000),
        listed: None,
        cause: Box::new(crate::agent::testkit::service_response(
            400,
            "prompt is too long: 250015 tokens > 250000 maximum",
        )),
    })
}

#[test]
fn an_overflow_narrows_the_window_evicts_and_retries_once() {
    let mut session = Agent::for_test("system").unwrap();
    let recorder = session.recorder();
    overflow_context(&mut session);
    let provider = scripted(
        "test-model",
        Script::new().then(overflow()).then(Reply::text("done")),
    );
    set_provider(&mut session, provider);
    let before = recorder.sync_count();
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("go".into()),
        &emit,
    );
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(recorder.sync_count() - before, 2, "one S1 per attempt");
    assert_eq!(
        session
            .mailbox
            .transact(|txn| txn.model().window())
            .unwrap(),
        Some(250_000)
    );
    assert!(
        !session
            .rendered_messages()
            .iter()
            .any(|m| m.content.first_text() == Some("OLDEST"))
    );
}

#[test]
fn a_second_overflow_ends_the_exchange_with_the_prior_window_stamped() {
    let mut session = Agent::for_test("system").unwrap();
    overflow_context(&mut session);
    let provider = scripted(
        "test-model",
        Script::new().then(overflow()).then(overflow()),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    match session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("go".into()),
        &emit,
    ) {
        Err(Fault::Provider(ProviderError::Overflow { limit, listed, .. })) => {
            assert_eq!((limit, listed), (Some(250_000), Some(250_000)));
        }
        other => panic!("expected overflow, got {other:?}"),
    }
}

#[test]
fn stale_token_measure_is_unknown_until_the_next_completion() {
    let mut session = Agent::for_test("system").unwrap();
    {
        let log = &mut session.body.log;
        log.append_user("old context".into(), None, Voice::Human, None)
            .unwrap();
        log.append_assistant(genai::chat::ChatMessage::assistant("answer"), None)
            .unwrap();
    }
    let at = session.body.log.context().log_len();
    session.body.readings.measure = Some(Measure { tokens: 99_000, at });
    assert_eq!(session.body.measured_input(), Some(99_000));
    session
        .body
        .log
        .evict(crate::record::Span::single(2), None, EditAuthority::Model)
        .unwrap();
    assert_eq!(session.body.measured_input(), None);
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::text("fresh completion")),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("new context".into()),
        &emit,
    );
    assert!(matches!(outcome, Ok(Outcome::Complete)));
    assert_eq!(session.body.measured_input(), Some(0));
}

#[test]
fn cancel_between_run_batch_and_drain_does_not_leak_reply_into_next_deliberation() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let exchange = SessionScope::default().child();
    let cancel = exchange.clone();
    T2_CANCEL.set(Some(Box::new(move || {
        cancel.cancel(CancelCause::Interrupted);
    })));
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::tool_calls(vec![
            ral_call("r1", "exarch-agents `reply 'stale'"),
            ral_call("c2", "t2-cancel-now"),
        ])),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)), "{outcome:?}");
    assert!(session.handle().status().unwrap().report.is_none());
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("c3", "1")]))
            .then(Reply::text("done")),
    );
    set_provider(&mut session, provider);
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human("continue".into()),
        &emit,
    );
    assert!(
        matches!(outcome, Ok(Outcome::Complete)),
        "a cancelled batch must not leak its reply: {outcome:?}"
    );
}

#[test]
fn stop_mid_batch_answers_untouched_calls_together_and_keeps_queued_prompts() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let exchange = open_for_drain(&mut session);
    let handle = session.handle();
    T2_CANCEL.set(Some(Box::new(move || {
        assert!(handle.stop_current());
        assert_eq!(handle.queued(), ["queued prompt"]);
        handle.steer("fresh prompt".into(), None).unwrap();
    })));
    T2_QUEUE.with(|cell| *cell.borrow_mut() = Some(session.handle()));
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("c1", "t2-queue-prompt"),
                ral_call("c2", "t2-cancel-now"),
                ral_call("c3", "return 3"),
                ral_call("c4", "return 4"),
            ]))
            .then(Reply::text("answered")),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    T2_QUEUE.with(|cell| *cell.borrow_mut() = None);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)), "{outcome:?}");
    let commits = commits(&session);
    assert_eq!(dispatch_ids(&commits), ["c1", "c2"]);
    let line = commits.last().unwrap().records();
    assert!(matches!(
        (line.first.value(), line.rest.as_slice()),
        (Record::Transcript(Transcript::ToolResult(third)), [fourth, cancelled])
            if third.id == "c3"
                && third.content == "[EXARCH // No result: the deliberation ended before this call ran.]"
                && matches!(fourth.value(), Record::Transcript(Transcript::ToolResult(r))
                    if r.id == "c4" && r.content == third.content)
                && matches!(cancelled.value(), Record::Forensic(Forensic::Cancelled))
    ));
    let exchange = session.take_exchange().expect("a fresh exchange");
    assert!(!exchange.is_cancelled());
    let outcome = session.deliberate(&exchange, &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let rendered = session.rendered_messages();
    let position = |text: &str| {
        rendered
            .iter()
            .position(|m| m.content.first_text() == Some(text))
            .unwrap()
    };
    assert!(position("go") < position("queued prompt\nfresh prompt"));
    assert!(position("queued prompt\nfresh prompt") < position("answered"));
}

#[test]
fn a_read_queued_mid_exchange_runs_at_the_tool_boundary_ahead_of_the_next_step() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    T2_QUEUE.with(|cell| *cell.borrow_mut() = Some(session.handle()));
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    ral_call("c1", "t2-queue-read"),
                    ral_call("c2", "t2-queue-prompt"),
                ]))
                .then(Reply::text("answered"))
                .then(Reply::text("ok"))
                .then(Reply::text("ok"))
                .then(Reply::text("ok")),
        ),
    );
    let exchange = open_for_drain(&mut session);
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    T2_QUEUE.with(|cell| *cell.borrow_mut() = None);
    let signals: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let fold = signals
        .iter()
        .position(|sig| {
            matches!(
                sig,
                crate::bus::Signal::Transient(_, Transient::Resources { .. })
            )
        })
        .unwrap();
    let answer = signals.iter().position(|sig| matches!(sig,
        crate::bus::Signal::Commit(_, commit) if commit.records().iter().any(|rec| matches!(rec.value(), Record::Transcript(Transcript::AssistantMessage { message, .. }) if message.content.first_text() == Some("answered")))
    )).unwrap();
    assert!(fold < answer);
    let rendered = session.rendered_messages();
    let position = |text: &str| {
        rendered
            .iter()
            .position(|m| m.content.first_text() == Some(text))
            .unwrap()
    };
    let tool_result = rendered
        .iter()
        .position(|m| m.role == ChatRole::Tool)
        .unwrap();
    assert!(tool_result < position("queued prompt"));
    assert!(position("queued prompt") < position("answered"));
}

#[test]
fn a_read_queued_after_a_prompt_runs_after_it_lands() {
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    T2_QUEUE.with(|cell| *cell.borrow_mut() = Some(session.handle()));
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    ral_call("c1", "t2-queue-prompt"),
                    ral_call("c2", "t2-queue-read"),
                ]))
                .then(Reply::text("answered"))
                .then(Reply::text("ok"))
                .then(Reply::text("ok"))
                .then(Reply::text("ok")),
        ),
    );
    let exchange = open_for_drain(&mut session);
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    T2_QUEUE.with(|cell| *cell.borrow_mut() = None);
    let signals: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let prompt = signals.iter().position(|sig| matches!(sig,
        crate::bus::Signal::Commit(_, commit) if commit.records().iter().any(|rec| matches!(rec.value(), Record::Transcript(Transcript::Steering { text, .. }) if text == "queued prompt"))
    )).unwrap();
    let fold = signals
        .iter()
        .position(|sig| {
            matches!(
                sig,
                crate::bus::Signal::Transient(_, Transient::Resources { .. })
            )
        })
        .unwrap();
    assert!(prompt < fold);
}

#[test]
fn a_mid_exchange_input_segment_commits_all_steering_on_one_line() {
    use crate::record::Control;

    for surface in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        let exchange = open_for_drain(&mut session);
        let worker = marshalled_child(&session, "worker", "`inherit");
        session.body.nursery.adopt(
            worker.handle(),
            Joined::new(std::thread::spawn(|| Teardown { failures: vec![] })),
        );
        let address = session.mailbox.address();
        address.steer("before".into(), None).unwrap();
        if surface {
            address.post_surface(session.generation(), None, vec![]);
        } else {
            address
                .post(Input::Child {
                    id: worker.id(),
                    name: "worker".into(),
                    status: ChildStatus::Failed(crate::record::ChildFailure::Cause(
                        crate::failure::HelperFailure::NoReply,
                    )),
                    elapsed: Duration::ZERO,
                })
                .unwrap();
        }
        address.steer("after".into(), None).unwrap();
        let expected = address.queued_posts();
        let provider = scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call("c1", "1")]))
                .then(Reply::tool_calls(vec![ral_call(
                    "r1",
                    "exarch-agents `reply 'done'",
                )])),
        );
        set_provider(&mut session, provider);
        let (emit, _rx) = crate::bus::dummy_emitter();
        let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
        assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
        let durable = commits(&session);
        let result = durable
            .iter()
            .find(|commit| {
                matches!(commit.records().first.value(),
                    Record::Transcript(Transcript::ToolResult(result)) if result.id == "c1"
                )
            })
            .unwrap();
        let take = durable.iter().find(|commit| matches!(commit.records().first.value(),
            Record::Control(Control::Taken { posts }) if posts.iter().copied().eq(expected.iter().copied())
        )).expect("one take for the whole steering segment");
        assert_eq!(take.number(), result.number() + 1);
        let records = line(take);
        let [
            Record::Control(Control::Taken { .. }),
            Record::Transcript(Transcript::Steering {
                text: before,
                voice: Voice::Human,
                ..
            }),
            notice @ ..,
            Record::Transcript(Transcript::Steering {
                text: after,
                voice: Voice::Human,
                ..
            }),
        ] = records.as_slice()
        else {
            panic!("the notice must land between the human posts: {records:?}");
        };
        assert_eq!((before.as_str(), after.as_str()), ("before", "after"));
        if surface {
            assert!(
                matches!(notice, [Record::Transcript(Transcript::Steering { text, voice: Voice::Harness, .. })]
                if text == "errand finished.")
            );
        } else {
            assert!(
                matches!(notice, [Record::Display(Display::SubagentDone { name, .. }),
                Record::Transcript(Transcript::Steering { text, voice: Voice::Harness, .. })]
                if name == "worker" && text.contains("ended without calling `reply`"))
            );
        }
    }
}

#[test]
fn answer_propagates_disconnect_from_arrival_worker_probe() {
    use ral_core::carrier::Disconnect;
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
    struct SeverOnResult {
        transport: Arc<ral_core::carrier::IdentityTransport>,
        cause: Disconnect,
    }
    impl Publish for SeverOnResult {
        fn commit(&self, commit: Commit) {
            if commit.records().iter().any(|recorded| {
                matches!(recorded.value(), Record::Transcript(Transcript::ToolResult(r)) if r.id == "c1")
            }) {
                use ral_core::carrier::Transport as _;
                self.transport.disconnect(self.cause.clone());
            }
        }
        fn synced(&self, _through: u64) {}
        fn transient(&self, _transient: Transient) {}
    }
    let mut session = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let exchange = open_for_drain(&mut session);
    let transport = Arc::clone(session.engine().identity());
    let cause = Disconnect::Closed(ral_core::fact::ConnectionClosed::TransportDropped);
    let recorder = session.recorder();
    let sever = cause.clone();
    T2_ARRIVAL.set(Some(Box::new(move || {
        recorder.attach(Box::new(SeverOnResult {
            transport,
            cause: sever,
        }));
    })));
    let done = DoneEvent {
        id: WorkerId(1),
        title: "boom".into(),
        elapsed_ms: 10,
        outcome: Done::Ok(()),
    };
    session
        .mailbox
        .address()
        .post_surface(session.generation(), Some(done), vec![]);
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("c1", "t2-arrive")]))
            .then(Reply::text("recovered")),
    );
    set_provider(&mut session, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    let outcome = session.deliberate_with_prompt(&exchange, Prompt::human("go".into()), &emit);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert!(session.handle().is_live());
    assert_eq!(session.generation(), 1);
    let records =
        crate::record::read_records(&session.log_dir().path().join("record.jsonl")).unwrap();
    assert!(records.iter().any(|r| matches!(
        r,
        Record::Forensic(Forensic::EngineReplacing { cause: c }) if *c == cause
    )));
}

#[test]
fn reply_boundary_preserves_input_and_helpers_but_invalidates_wakeups() {
    for source in 0..4 {
        let parent = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
        let mut child = marshalled_child(&parent, "helper", "`inherit");
        let grandchild = test_agent(
            &parent.fleet,
            TestAgentSpec::child("grandchild", &child.handle(), child.mailbox.home().child()),
        )
        .unwrap();
        child.body.nursery.adopt(
            (*grandchild).clone(),
            Joined::new(std::thread::spawn(|| Teardown { failures: vec![] })),
        );
        let address = child.mailbox.address();
        crate::agent::testkit::schedule(
            &mut child,
            crate::schedule::Trigger::After(Duration::from_hours(1)),
            "scheduled follow-up".into(),
            "follow-up".into(),
        );

        let owner = parent.handle();
        let recipient = child.handle();
        let id = grandchild.id();
        T2_ARRIVAL.set(Some(Box::new(move || match source {
            0 => recipient
                .message(&owner, "boundary delivery".into())
                .unwrap(),
            1 => recipient.steer("boundary delivery".into(), None).unwrap(),
            2 => address
                .post(Input::Wakeup {
                    booking: 17,
                    text: "boundary delivery".into(),
                })
                .unwrap(),
            _ => address
                .post(Input::Child {
                    id,
                    name: "grandchild".into(),
                    status: ChildStatus::Failed(crate::record::ChildFailure::Cause(
                        crate::failure::HelperFailure::NoReply,
                    )),
                    elapsed: Duration::ZERO,
                })
                .unwrap(),
        })));
        let provider = scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    ral_call("first", "exarch-agents `reply 'first'"),
                    ral_call("arrival", "t2-arrive"),
                ]))
                .then(Reply::tool_calls(vec![ral_call(
                    "second",
                    "exarch-agents `reply 'second'",
                )])),
        );
        set_provider(&mut child, provider);
        let (tx, rx) = crate::bus::channel();
        let emit = Emitter::new(tx, child.id());
        let outcome = child.deliberate_with_prompt(
            &child.mailbox.home().child(),
            Prompt::human("original task".into()),
            &emit,
        );
        assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
        assert!(grandchild.is_live(), "reply does not dismiss helpers");
        assert!(crate::agent::testkit::schedules(&child).is_empty());

        assert!(
            !serde_json::to_string(&child.rendered_messages())
                .unwrap()
                .contains("boundary delivery")
        );
        assert!(
            !crate::bus::drain_records(&rx)
                .iter()
                .any(|r| matches!(r, Record::Display(Display::SubagentDone { .. })))
        );
        if source == 2 {
            assert!(
                !child.mailbox.has_input(),
                "report withdraws queued wakeups"
            );
        } else {
            assert!(
                child.mailbox.has_input(),
                "input stays queued at the reply boundary"
            );
            let exchange = child.take_exchange().expect("live input survives reply");
            let outcome = child.deliberate(&exchange, &emit);
            assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
            assert!(
                serde_json::to_string(&child.rendered_messages())
                    .unwrap()
                    .contains(if source == 3 {
                        "agent 'grandchild' failed after 0 secs: ended without calling `reply`"
                    } else {
                        "boundary delivery"
                    })
            );
        }
        assert!(child.is_ready());
    }
}

#[test]
fn a_rewrite_queued_before_reply_boundary_input_runs_before_admission() {
    let parent = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let mut child = marshalled_child(&parent, "helper", "`inherit");
    let handle = child.handle();
    T2_ARRIVAL.set(Some(Box::new(move || {
        let _posted = handle.command(Command::Rewrite(crate::bus::Rewrite::Rewind(1)));
        handle.steer("after rewind".into(), None).unwrap();
    })));
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("first", "exarch-agents `reply 'first'"),
                ral_call("arrival", "t2-arrive"),
            ]))
            .then(Reply::tool_calls(vec![ral_call(
                "second",
                "exarch-agents `reply 'second'",
            )])),
    );
    set_provider(&mut child, provider);
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, child.id());
    assert!(matches!(
        child.deliberate_with_prompt(
            &child.mailbox.home().child(),
            Prompt::human("before rewind".into()),
            &emit
        ),
        Ok(Outcome::Replied)
    ));
    take_posted_command(&mut child, &emit);
    let exchange = child.take_exchange().expect("follow-up input");
    assert!(matches!(
        child.deliberate(&exchange, &emit),
        Ok(Outcome::Replied)
    ));
    let view = serde_json::to_string(&child.rendered_messages()).unwrap();
    assert!(!view.contains("before rewind"));
    assert!(view.contains("after rewind"));
    assert!(child.is_ready());
}

#[test]
fn a_returning_roots_reply_leaves_arrivals_queued_without_an_extra_request() {
    let mut root = dressed_trunk(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS));
    let handle = root.handle();
    T2_ARRIVAL.set(Some(Box::new(move || {
        handle.steer("later task".into(), None).unwrap();
    })));
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("first", "exarch-agents `reply 'first'"),
                ral_call("arrival", "t2-arrive"),
            ]))
            .then(Reply::panicking()),
    );
    set_provider(&mut root, provider);
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, root.id());
    let outcome = root.deliberate_with_prompt(
        &root.mailbox.home().child(),
        Prompt::human("one task".into()),
        &emit,
    );
    assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
    assert!(root.is_ready());
    assert_eq!(root.handle().queued(), ["later task"]);
    assert_eq!(
        crate::bus::drain_records(&rx)
            .iter()
            .filter(|r| matches!(r, Record::Forensic(Forensic::TurnStarted { .. })))
            .count(),
        1
    );
}

#[test]
fn two_new_roots_share_a_client_but_only_the_overflowing_root_learns_its_window() {
    let mut source = trunk(false);
    let provider = scripted(
        "test-model",
        Script::new()
            .then(overflow())
            .then(Reply::text("retried"))
            .then(Reply::text("untouched")),
    );
    set_provider(&mut source, provider.clone());
    let mut first = crate::agent::testkit::human_child(
        &source,
        crate::record::Memory::Amnemon,
        Some("first".into()),
    )
    .unwrap();
    let mut second = crate::agent::testkit::human_child(
        &source,
        crate::record::Memory::Amnemon,
        Some("second".into()),
    )
    .unwrap();
    assert!(Arc::ptr_eq(&first.body.client, &second.body.client));
    overflow_context(&mut first);
    let (emit, _rx) = crate::bus::dummy_emitter();
    for agent in [&mut first, &mut second] {
        assert!(matches!(
            agent.deliberate_with_prompt(
                &SessionScope::default().child(),
                Prompt::human("go".into()),
                &emit
            ),
            Ok(Outcome::Complete)
        ));
    }
    assert_eq!(
        first.handle().status().unwrap().selected.context_window,
        None
    );
    assert_eq!(
        first.mailbox.transact(|txn| txn.model().window()).unwrap(),
        Some(250_000)
    );
    assert_eq!(
        second.mailbox.transact(|txn| txn.model().window()).unwrap(),
        None
    );
    for (agent, count) in [(&first, 1), (&second, 0)] {
        let records =
            crate::record::read_records(&agent.log_dir().path().join(crate::record::RECORD))
                .unwrap();
        assert_eq!(records.iter().filter(|record| matches!(record, Record::Control(crate::record::Control::WindowNarrowed { model, context_window: 250_000 }) if model == "test-model")).count(), count);
    }
    assert_eq!(provider.selected().context_window, None);
}

#[test]
fn an_old_models_late_overflow_after_switch_records_nothing() {
    let mut session = trunk(false);
    Arc::get_mut(&mut session.fleet).unwrap().launch.bureau =
        Arc::new(crate::provider::Bureau::scripted([Script::new()]));
    session
        .handle()
        .command(Command::Model(crate::provider::Pick {
            choice: crate::provider::Choice {
                account: crate::provider::Account::built_in("openai"),
                model: "new-model".into(),
                via: None,
            },
            tuning: crate::provider::Tuning::default(),
        }))
        .unwrap();
    let (emit, _rx) = crate::bus::dummy_emitter();
    take_posted_command(&mut session, &emit);
    let before = session.log_dir().read(crate::record::RECORD).unwrap();
    let error = ProviderError::Overflow {
        model: "test-model".into(),
        provider: None,
        sent: Some(101),
        limit: Some(100),
        listed: None,
        cause: Box::new(crate::agent::testkit::service_response(
            400,
            "prompt is too long: 101 tokens > 100 maximum",
        )),
    };
    assert!(matches!(
        session.relieve(&SessionScope::default().child(), error, false),
        Err(Fault::Provider(ProviderError::Overflow { .. }))
    ));
    assert_eq!(
        session.log_dir().read(crate::record::RECORD).unwrap(),
        before
    );
    assert_eq!(
        session.handle().status().unwrap().selected.model,
        "new-model"
    );
    assert_eq!(
        session
            .mailbox
            .transact(|txn| txn.model().window())
            .unwrap(),
        None
    );
}

#[test]
fn a_ring_pending_through_a_shell_call_is_answered_once_after_its_results() {
    let mut session = Agent::for_test_with(crate::agent::TestLaunch {
        allow_schedule: true,
        definitions: dressed(|runtime| runtime.install_builtins(T2_CANCEL_BUILTINS)),
        ..crate::agent::TestLaunch::new("system")
    })
    .unwrap();
    let address = session.mailbox.address();
    T2_CANCEL.set(Some(Box::new(move || {
        assert!(address.queued_posts().is_empty(), "a ring must not post");
    })));
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("hold", "t2-cancel-now")]))
            .then(Reply::text("done")),
    );
    set_provider(&mut session, provider);
    crate::agent::testkit::schedule(
        &mut session,
        crate::schedule::Trigger::At(jiff::Timestamp::now()),
        "wake after call".into(),
        "inside".into(),
    );
    // Pending from before the call; the deadline's own ring coalesces with it.
    session
        .body
        .schedules
        .ring("inside", &session.mailbox.address());
    let (emit, _rx) = crate::bus::dummy_emitter();
    assert!(matches!(
        session.deliberate_with_prompt(
            &SessionScope::default().child(),
            Prompt::human("go".into()),
            &emit
        ),
        Ok(Outcome::Complete)
    ));
    let records =
        crate::record::read_records(&session.log_dir().path().join(crate::record::RECORD)).unwrap();
    let result = records
        .iter()
        .position(|record| matches!(record, Record::Transcript(Transcript::ToolResult(_))))
        .unwrap();
    let fires: Vec<_> = records.iter().enumerate().filter(|(_, record)| matches!(record, Record::Control(crate::record::Control::Posted(post)) if post.voice == Some(Voice::Wakeup))).collect();
    assert_eq!(fires.len(), 1);
    assert!(result < fires[0].0);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(
                record,
                Record::Transcript(Transcript::Steering {
                    voice: Voice::Wakeup,
                    ..
                })
            ))
            .count(),
        1
    );
    let before = session.log_dir().read(crate::record::RECORD).unwrap();
    session.fire_schedules().unwrap();
    assert_eq!(
        session.log_dir().read(crate::record::RECORD).unwrap(),
        before
    );
}

fn dispatch_ids(commits: &[Commit]) -> Vec<&str> {
    commits
        .iter()
        .flat_map(Commit::records)
        .filter_map(|rec| match rec.value() {
            Record::Transcript(Transcript::ToolDispatched { id }) => Some(id.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn mid_run_loss_answers_the_untouched_suffix_together_with_or_without_replacement() {
    use crate::agent::Factory as _;
    use crate::test_helper::{FakeFactory, Guest};
    for replace in [true, false] {
        let factory = FakeFactory::new(Guest::Spawns);
        let (mut session, _scratch) = Agent::wire_for_test(
            crate::agent::TestLaunch {
                returns: false,
                fuel: 1,
                search: false,
                ..crate::agent::TestLaunch::new("system")
            },
            factory.engine().unwrap(),
            factory.clone(),
        );
        if !replace {
            session.losses = crate::agent::MAX_CONSECUTIVE_LOSSES;
        }
        let kill = format!(
            "exarch-pins `set [key: \"mid\", body: `text [spans: [[text: \"kept\"]]]]\n\
             /bin/sh -c '[ \"$PPID\" != \"{}\" ] && kill -9 \"$PPID\"'",
            std::process::id()
        );
        let script = Script::new().then(Reply::tool_calls(vec![
            ral_call("killed", &kill),
            ral_call("next", "return 2"),
            ral_call("last", "return 3"),
        ]));
        let script = if replace {
            script
                .then(Reply::tool_calls(vec![ral_call("fresh", "4")]))
                .then(Reply::text("recovered"))
        } else {
            script.then(Reply::panicking())
        };
        set_provider(&mut session, scripted("test-model", script));
        let (emit, _rx) = crate::bus::dummy_emitter();
        let outcome = session.deliberate_with_prompt(
            &SessionScope::default().child(),
            Prompt::human("run the batch".into()),
            &emit,
        );
        let expected = if replace {
            assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
            assert_eq!(session.generation(), 1);
            EngineLost::UNRUN_AFTER_REPLACEMENT.to_string()
        } else {
            let Err(Fault::Disconnected(cause)) = outcome else {
                panic!("expected terminal engine loss, got {outcome:?}");
            };
            assert!(session.live_engine().is_none());
            EngineLost::running(&cause, session.run_dir()).to_string()
        };
        assert_eq!(factory.dialled(), if replace { 2 } else { 1 });
        assert!(session.is_ready());
        let commits = commits(&session);
        let dispatched: &[&str] = if replace {
            &["killed", "fresh"]
        } else {
            &["killed"]
        };
        assert_eq!(dispatch_ids(&commits), dispatched);
        let answers: Vec<_> = commits
            .iter()
            .filter_map(|commit| {
                let line = commit.records();
                match line.first.value() {
                    Record::Transcript(Transcript::ToolResult(result)) => {
                        Some((result, &line.rest[..]))
                    }
                    _ => None,
                }
            })
            .collect();
        let (interrupted, fresh) = answers.split_at(2);
        assert!(
            matches!(interrupted, [(killed, [verdict]), (next, [last])]
            if killed.id == "killed"
                && (!replace || killed.content.contains("Partial effects"))
                && killed.content.contains("TURN:")
                && matches!(verdict.value(), Record::Display(Display::Verdict { verdict, .. }) if verdict.failed)
                && next.id == "next" && next.content == expected
                && matches!(last.value(), Record::Transcript(Transcript::ToolResult(r))
                    if r.id == "last" && r.content == expected)),
            "{answers:?}"
        );
        if replace {
            assert!(
                matches!(fresh, [(result, [verdict])] if result.id == "fresh"
                && matches!(verdict.value(), Record::Display(Display::Verdict { verdict, .. }) if !verdict.failed)),
                "the replacement may dispatch only a new batch: {fresh:?}"
            );
        } else {
            assert!(
                fresh.is_empty(),
                "terminal loss has no later batch: {fresh:?}"
            );
        }
    }
}

#[test]
fn an_uncertified_engine_end_takes_precedence_over_cancellation_in_the_walk() {
    let mut session = Agent::for_test("system").unwrap();
    let calls = vec![ral_call("a", "return 1"), ral_call("b", "return 2")];
    open_tool_batch(&mut session, calls.clone());
    session.lose(Loss::Uncertified);
    let exchange = SessionScope::default().child();
    exchange.cancel(CancelCause::Interrupted);
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let (emit, _rx) = crate::bus::dummy_emitter();
    session.run_batch(&exchange, calls, &emit).unwrap();
    assert_eq!(recorder.sync_count(), before);
    assert!(session.is_ready());
    let commits = commits(&session);
    assert_eq!(dispatch_ids(&commits), [] as [&str; 0]);
    let answers: Vec<_> = commits
        .last()
        .unwrap()
        .records()
        .iter()
        .map(|record| {
            let Record::Transcript(Transcript::ToolResult(answer)) = record.value() else {
                panic!("the repair line should contain only tool answers: {record:?}");
            };
            (answer.id.as_str(), answer.content.as_str())
        })
        .collect();
    assert_eq!(
        answers,
        [
            ("a", "the ral engine has ended"),
            ("b", "the ral engine has ended")
        ]
    );
}

#[test]
fn a_fourth_loss_with_no_completed_run_between_ends_the_agent() {
    use crate::agent::{EngineState, Loss};
    use ral_core::carrier::Disconnect;
    use ral_core::fact::ConnectionClosed;

    let mut session = Agent::for_test("system").unwrap();
    let (emit, _rx) = crate::bus::dummy_emitter();
    let lose = |session: &mut Agent| {
        session
            .engine()
            .transport()
            .disconnect(Disconnect::Closed(ConnectionClosed::TransportDropped));
        set_provider(
            session,
            scripted("test-model", Script::new().then(Reply::text("ok"))),
        );
        session.deliberate_with_prompt(
            &SessionScope::default().child(),
            Prompt::human("at rest".into()),
            &emit,
        )
    };
    let lose_three = |session: &mut Agent| {
        for losses in 1..=3u8 {
            assert!(matches!(lose(session), Ok(Outcome::Complete)));
            assert_eq!(session.losses, losses);
        }
    };

    lose_three(&mut session);
    let ran = session.ral(&SessionScope::default().child(), "$[1 + 1]", 5, &emit);
    assert!(!ran.failed, "{}", ran.text);
    assert_eq!(session.losses, 0, "a completed run resets the count");
    lose_three(&mut session);

    assert!(matches!(lose(&mut session), Err(Fault::Disconnected(_))));
    assert!(matches!(
        session.state,
        EngineState::Lost(Loss::Disconnected(_))
    ));
}
