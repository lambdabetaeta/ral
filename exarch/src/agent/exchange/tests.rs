mod brief;
mod look;
mod scripted;
mod unoffered;

use super::*;
use crate::agent::Prompt;
use crate::agent::testkit::*;
use crate::bus::UserAction;
use crate::bus::{AgentLog, Lease, commits};
use crate::provider::scripted::{Reply, Script};
use crate::record::Voice;
use crate::record::{
    AgentCommand, Cause, Commit, Control, Decision, EnquiryAction, Line, PostId, Record, Sender,
    Status, Transcript, ViewEvent,
};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::Transport as _;
use ral_core::process::{CancelCause, SessionScope};
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::{Shell, Value};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

type Act = Box<dyn FnOnce()>;

thread_local! {
    static ON_CALL: RefCell<VecDeque<Act>> = const { RefCell::new(VecDeque::new()) };
}

/// Queue work for this thread's next `test-hook` call.
fn on_call(act: impl FnOnce() + 'static) {
    ON_CALL.with_borrow_mut(|acts| acts.push_back(Box::new(act)));
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn hook(_: &[Value], _: &Mooring, _: &mut Shell) -> Settled<Value> {
    if let Some(act) = ON_CALL.with_borrow_mut(VecDeque::pop_front) {
        act();
    }
    Ok(Value::UNIT)
}

static HOOK: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("test-hook"),
    scheme_test_clear_block_forever,
    "test-only: act in the middle of a tool batch.",
    BuiltinBody::Static(hook),
)];

fn hooked_trunk() -> Agent {
    dressed_trunk(|runtime| runtime.install_builtins(&HOOK))
}

/// Each inner list is one turn's calls, spelt `id: source`.
fn calling(turns: &[&[&str]]) -> Script {
    turns.iter().fold(Script::new(), |script, calls| {
        let calls = calls.iter().map(|call| {
            let (id, source) = call.split_once(": ").expect("`id: source`");
            ral_call(id, source)
        });
        script.then(Reply::tool_calls(calls.collect()))
    })
}

fn run_script(session: &mut Agent, script: Script) {
    set_provider(session, scripted("test-model", script));
}

/// One prompt no exchange or mailbox stands behind.
fn deliberate(session: &mut Agent, prompt: &str) -> Result<Outcome, Fault> {
    session.deliberate_with_prompt(
        &session.mailbox.home().child(),
        Prompt::human(prompt.into()),
    )
}

/// The steered prompt `text`, taken up.
fn exchange(session: &mut Agent, text: &str) -> Lease {
    session.address().say(text).unwrap();
    session.take_exchange().expect("the prompt is taken")
}

fn records(session: &Agent) -> Vec<Record> {
    commits(session.emitter())
        .into_iter()
        .flat_map(Commit::into_records)
        .map(crate::record::Recorded::into_value)
        .collect()
}

fn requests(records: &[Record]) -> usize {
    let started = |r: &&Record| matches!(r, Record::Forensic(Forensic::TurnStarted { .. }));
    records.iter().filter(started).count()
}

/// Render the agent's turns for the selected model.
fn sent(session: &Agent) -> Vec<ChatMessage> {
    let context = session.body.log.context();
    context.rendered_for(&session.reader())
}

/// The texts of the turns the model is shown, in order.
fn shown(session: &Agent) -> Vec<String> {
    let messages = sent(session).into_iter();
    messages
        .filter(|m| !is_began(m))
        .filter_map(|m| m.content.first_text().map(str::to_string))
        .collect()
}

#[test]
fn turn_started_precedes_the_first_sync_and_a_sync_failure_ends_the_life() {
    let mut session = Agent::for_test("system").unwrap();
    run_script(&mut session, Script::new());
    session.address().say("request").unwrap();
    let recorder = session.emitter();
    let before = recorder.sync_count();
    let observed = recorder.clone();
    recorder.before_sync(move || {
        let commits = commits(&observed);
        let [.., take, started] = commits.as_slice() else {
            panic!("take-up and request precede the sync");
        };
        assert!(matches!(take.values().as_slice(), [
            Record::Control(Control::JobOpened),
            Record::Control(Control::Taken { .. }),
            Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, .. }),
        ] if text == "request"));
        assert!(matches!(
            started.values().as_slice(),
            [Record::Forensic(Forensic::TurnStarted { .. })]
        ));
        Err(std::io::Error::other("request sync failed"))
    });
    let exchange = session.take_exchange().expect("the prompt is taken first");
    let result = session.deliberate(&exchange);
    assert!(
        matches!(result, Err(Fault::Unavailable(ref failure)) if failure.to_string().contains("request sync failed"))
    );
    assert_eq!(session.emitter().sync_count() - before, 1);
    assert!(!session.address().is_live());
}

#[test]
fn a_completion_append_failure_stops_the_batch_and_the_next_model_request() {
    let mut session = hooked_trunk();
    let writer = session.emitter().clone();
    on_call(move || writer.fail_after(17));
    on_call(|| panic!("the second call must not run"));
    run_script(
        &mut session,
        calling(&[&["first: test-hook", "second: test-hook"]]).then(Reply::panicking()),
    );
    let before = session.emitter().sync_count();
    let result = deliberate(&mut session, "run both");
    let Err(Fault::Unavailable(failure)) = result else {
        panic!("the completion must fail as recording, got {result:?}")
    };
    let recorder = session.emitter();
    assert_eq!(
        failure.failure(),
        recorder.check_available().unwrap_err().failure()
    );
    assert_eq!(recorder.sync_count() - before, 2, "the request, the call");
    let context = session.body.log.context();
    assert!(context.pending_calls().eq(["first", "second"]));
    assert!(
        context.in_flight().is_some(),
        "the first call was not completed"
    );
    assert!(!session.address().is_live());
    let dir = session.run_dir();
    let saved =
        crate::record::recover::scan(dir.open(crate::record::RECORD).unwrap(), dir).unwrap();
    assert!(saved.tear().is_some(), "the failed completion left a tear");
    let end = usize::try_from(saved.replay.written().end).unwrap();
    let bytes = dir.read(crate::record::RECORD).unwrap();
    let saved: Vec<Record> = bytes[..end]
        .split_inclusive(|&byte| byte == b'\n')
        .flat_map(|line| {
            let line = line.strip_suffix(b"\n").expect("a whole line");
            match crate::record::parse_line(line).expect("a sealed line").1 {
                Line::Local { rows, .. } => rows.into_iter().map(Record::from).collect(),
                Line::Decision(Decision::Start { .. }) => Vec::new(),
                Line::Decision(other) => panic!("one root only founds: {other:?}"),
            }
        })
        .collect();
    assert_eq!(requests(&saved), 1);
    assert_eq!(dispatched(&saved), ["first"]);
    assert!(!saved.iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::ToolResult(_)) | Record::Display(ViewEvent::Verdict { .. })
    )));
}

#[test]
fn stop_after_the_first_steering_recalls_the_remaining_human_input() {
    let mut session = hooked_trunk();
    let exchange = exchange(&mut session, "go");
    let handle = session.address().clone();
    let job = handle.inspect(|view| view.mail().job()).unwrap().unwrap();
    let stopper = handle.clone();
    super::AFTER_STEERING.set(Some(Box::new(move || {
        assert_eq!(stopper.stop(job).unwrap(), Some(vec!["second".into()]));
        stopper.say("fresh").unwrap();
    })));
    on_call(move || {
        handle.say("first").unwrap();
        handle
            .act(UserAction::Command(AgentCommand::Resources))
            .unwrap();
        handle.say("second").unwrap();
    });
    run_script(&mut session, calling(&[&["one: test-hook"]]));
    let outcome = session.deliberate(&exchange).unwrap();
    assert!(matches!(outcome, Outcome::Cancelled));
    assert!(exchange.is_cancelled() && session.is_ready());
    assert_eq!(session.address().queued(), ["/resources", "fresh"]);
    let records = records(&session);
    let steered = records.iter().filter_map(|record| match record {
        Record::Transcript(Transcript::Steering { text, .. }) => Some(text.as_str()),
        _ => None,
    });
    assert!(steered.eq(["first"]));
    assert_eq!(requests(&records), 1);
}

fn survey_before(session: &Agent, commits: &[Commit], line: u64) -> crate::card::Card {
    let (birth, tail) = commits.split_first().expect("the owner has a head");
    let Record::Control(Control::SessionStarted { started, .. }) = birth.records().first.value()
    else {
        panic!("the first slice starts the owner");
    };
    let mut log = AgentLog::born(
        session.emitter().clone(),
        session.run_dir(),
        started,
        birth,
        None,
    );
    for commit in tail.iter().take_while(|commit| commit.number() < line) {
        log.replay(commit);
    }
    log.context().card()
}

#[test]
fn steering_context_and_open_take_in_order_between_requests() {
    let mut session = hooked_trunk();
    run_script(
        &mut session,
        calling(&[&["arrival: test-hook", "last: 2"]]).then(Reply::text("finished")),
    );
    let exchange = exchange(&mut session, "start");
    let handle = session.address().clone();
    // Long enough for the survey's count of KB to tell which of them it saw.
    let [first_said, second_said] = ["first ", "second "].map(|word| word.repeat(400));
    let [said, said_after] = [first_said.clone(), second_said.clone()];
    on_call(move || {
        handle.say(&said).unwrap();
        handle
            .act(UserAction::Command(AgentCommand::Context))
            .unwrap();
        handle.say(&said_after).unwrap();
        let open = AgentCommand::New {
            name: Some("walk-child".into()),
        };
        handle.act(UserAction::Command(open)).unwrap();
        handle.say("third").unwrap();
    });
    let before = session.emitter().sync_count();
    session.fleet.log.listen();
    let outcome = session.deliberate(&exchange);
    let hatched = session.fleet.log.named("walk-child");
    let hatched = hatched.expect("the hatch starts a root");
    session.fleet.log.exit_root(hatched.id(), Cause::Ended);
    assert_eq!(session.fleet.join_children(), [] as [String; 0]);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        session.emitter().sync_count() - before,
        10,
        "two requests, two calls, five posts, and the birth"
    );
    assert!(!has_input(session.address()));

    let durable = commits(session.emitter());
    let posts: Vec<_> = durable
        .iter()
        .filter(|commit| {
            commit.values().iter().any(
                |row| matches!(row, Record::Control(Control::Posted(post)) if post.text != "start"),
            )
        })
        .map(PostId::of)
        .collect();
    let [first, read, second, open_post, third] = posts.as_slice() else {
        panic!("five posts arrived during the batch: {posts:?}");
    };
    let finished = |commit: &Commit| {
        matches!(commit.records().first.value(),
            Record::Transcript(Transcript::ToolResult(result)) if result.id == "last")
    };
    let last = durable.iter().position(finished).unwrap();
    let [steer1, survey, steer2, open, steer3, request, ..] = &durable[last + 1..] else {
        panic!("five takes and a request follow the batch");
    };
    let request = request.values();
    assert!(matches!(
        request.as_slice(),
        [Record::Forensic(Forensic::TurnStarted { .. })]
    ));
    for (commit, post, expected) in [
        (steer1, first, first_said.as_str()),
        (steer2, second, second_said.as_str()),
        (steer3, third, "third"),
    ] {
        assert!(matches!(commit.values().as_slice(), [
            Record::Control(Control::Taken { posts }),
            Record::Transcript(Transcript::Steering { text, voice: Voice::Human, .. }),
        ] if posts.iter().eq([post]) && text == expected));
    }
    let survey_line = survey.values();
    let [
        Record::Control(Control::Taken { posts }),
        Record::Display(ViewEvent::Readout { card }),
    ] = survey_line.as_slice()
    else {
        panic!("the survey belongs to the read's take: {survey_line:?}");
    };
    assert!(posts.iter().eq([read]));
    assert_eq!(
        card,
        &survey_before(&session, &durable, survey.number()),
        "the read sees only the first steering line"
    );
    let line = open.values();
    assert!(
        matches!(line.first(), Some(Record::Control(Control::Taken { posts })) if posts.iter().eq([open_post]))
    );
    assert!(line.iter().any(|record| matches!(record,
        Record::Display(ViewEvent::HarnessCall { verb, .. }) if *verb == EnquiryAction::New)));
    let said = session.fleet.log.said();
    let born = |line: &Commit| {
        let number = line.number();
        let told = said.iter().find(|told| told.line == number);
        let agents = &told.expect("each line is told").agents;
        (agents.get(&hatched.id())).is_some_and(|agent| agent.vitals.is_some())
    };
    assert!(!born(open) && born(steer3));
}

#[test]
fn provider_error_mid_deliberation_does_not_wedge_session() {
    let mut session = Agent::for_test("system").unwrap();
    let ended = ProviderError::stream_ended_without_end("test-service", "test-model");
    run_script(
        &mut session,
        calling(&[&["c1: let kept = 7"]])
            .then(Reply::error(ended))
            .then(Reply::text("ok")),
    );
    let first = deliberate(&mut session, "first exchange");
    assert!(matches!(first, Err(Fault::Provider(_))), "{first:?}");
    assert!(session.is_ready());
    let second = deliberate(&mut session, "second exchange after error");
    assert!(matches!(second, Ok(Outcome::Complete)), "{second:?}");
    assert!(scope_has(&mut session, "kept"));
}

fn overflow(limit: u64) -> ProviderError {
    ProviderError::Overflow {
        model: "test-model".into(),
        provider: None,
        sent: Some(limit + 15),
        limit: Some(limit),
        listed: None,
        cause: Box::new(service_response(400, "prompt is too long")),
    }
}

/// An overflow narrows the model's window, folds the old turns and asks once
/// more; a second one ends the exchange, stamped with the window it broke.
#[test]
fn an_overflow_narrows_the_window_folds_and_retries_once() {
    for again in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        close_exchange(&mut session, "OLDEST", &"y".repeat(1000));
        for _ in 0..3 {
            close_exchange(&mut session, &"x".repeat(1000), &"y".repeat(1000));
        }
        let retry = if again {
            Reply::error(overflow(250_000))
        } else {
            Reply::text("done")
        };
        let script = Script::new().then(Reply::error(overflow(250_000)));
        run_script(&mut session, script.then(retry));
        let before = session.emitter().sync_count();
        let outcome = deliberate(&mut session, "go");
        assert!(
            match &outcome {
                Ok(Outcome::Complete) => !again,
                Err(Fault::Provider(ProviderError::Overflow { limit, listed, .. })) =>
                    again && (*limit, *listed) == (Some(250_000), Some(250_000)),
                _ => false,
            },
            "{outcome:?}"
        );
        assert_eq!(
            session.emitter().sync_count() - before,
            2,
            "one per request"
        );
        let window = session.address().inspect(|view| view.model().window());
        assert_eq!(window.unwrap(), Some(250_000));
        let narrowed = |r: &&Record| {
            matches!(r, Record::Control(Control::WindowNarrowed { model, context_window: 250_000 })
                if model == "test-model")
        };
        assert_eq!(records(&session).iter().filter(narrowed).count(), 1);
        let copied = |r: &&Record| matches!(r, Record::Transcript(Transcript::Gisted { .. }));
        assert_eq!(records(&session).iter().filter(copied).count(), 1);
        assert!(!shown(&session).contains(&"OLDEST".to_string()));
        // An event's brackets hold a name, so a note opens on none.
        let noted = |r: &&Record| {
            matches!(r, Record::Forensic(Forensic::SystemNote { text })
                if text.ends_with("; folded the older turns and retrying") && !text.starts_with('['))
        };
        assert_eq!(records(&session).iter().filter(noted).count(), 1);
    }
}

/// The context is what would be sent now, at the rate of the last count.
#[test]
fn what_came_since_a_count_is_counted_and_what_a_fold_took_is_not() {
    let mut session = chat_trunk();
    close_exchange(&mut session, &"w ".repeat(200_000), "answer");
    let used = |session: &Agent| session.body.reading(&session.reader(), None).used;
    let sent = |session: &Agent| session.body.log.context().bytes_now(&session.reader());
    let bytes = sent(&session);
    session.body.gauges.record_measure(100_000, bytes);
    assert_eq!(used(&session), 100_000, "the count itself");

    close_exchange(&mut session, &"w ".repeat(60_000), "answer");
    let grown = used(&session);
    assert!((129_000..131_000).contains(&grown), "{grown}");

    session.body.log.gist(&[(1, 2, "answered")]).unwrap();
    assert_eq!(used(&session), grown, "a gist that waits");
    session.body.log.fold(0, None).unwrap();
    let folded = used(&session);
    assert!((29_000..31_000).contains(&folded), "{folded}");

    // One reply is counted as nought, one says nothing of its usage.
    session.body.gauges.record_measure(0, bytes);
    run_script(&mut session, Script::new().then(Reply::text("fresh")));
    let outcome = deliberate(&mut session, &"w ".repeat(60_000));
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let kept = used(&session);
    assert!((59_000..61_000).contains(&kept), "{kept}");
}

/// A short prompt is counted with its tools and what the service adds; the
/// answer to it is not weighed at that rate, which would copy lines over it.
#[test]
fn what_a_count_holds_beside_the_text_does_not_grow_with_it() {
    let mut session = chat_trunk();
    let answer = Reply::text(&"w ".repeat(10_000)).input(2_679);
    run_script(&mut session, Script::new().then(answer));
    let outcome = deliberate(&mut session, "hi");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let used = session.body.reading(&session.reader(), None).used;
    assert!((7_000..14_000).contains(&used), "{used}");
}

/// A stop drops the reply staged before it: it neither ends this exchange nor
/// the next.
#[test]
fn cancel_between_run_batch_and_drain_does_not_leak_reply_into_next_deliberation() {
    let mut session = hooked_trunk();
    session.seed("go".into());
    let exchange = session.take_exchange().expect("the seed is taken");
    let handle = session.address().clone();
    on_call(move || assert!(handle.stop_current()));
    run_script(
        &mut session,
        calling(&[
            &["r1: exarch-agents `reply 'stale'", "c2: test-hook"],
            &["c3: 1"],
        ])
        .then(Reply::text("done")),
    );
    let outcome = session.deliberate(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)), "{outcome:?}");
    assert_eq!(dispatched(&records(&session)), ["r1", "c2"]);
    let staged = |r: &Record| matches!(r, Record::Display(ViewEvent::HarnessCall { verb, outcome: Ok(_), .. }) if *verb == EnquiryAction::Reply);
    assert!(records(&session).iter().any(staged));
    let reported = session.address().inspect(|view| view.report().is_some());
    assert!(!reported.unwrap());
    let outcome = deliberate(&mut session, "continue");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
}

#[test]
fn stop_mid_batch_answers_untouched_calls_together_and_keeps_queued_prompts() {
    let mut session = hooked_trunk();
    let stopped = exchange(&mut session, "go");
    let handle = session.address().clone();
    let queue = handle.clone();
    on_call(move || {
        queue.say("queued prompt").unwrap();
    });
    on_call(move || {
        assert!(handle.stop_current());
        assert_eq!(handle.queued(), ["queued prompt"]);
        handle.say("fresh prompt").unwrap();
    });
    run_script(
        &mut session,
        calling(&[&[
            "c1: test-hook",
            "c2: test-hook",
            "c3: return 3",
            "c4: return 4",
        ]])
        .then(Reply::text("answered")),
    );
    let outcome = session.deliberate(&stopped);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)), "{outcome:?}");
    assert_eq!(dispatched(&records(&session)), ["c1", "c2"]);
    let last = commits(session.emitter()).pop().unwrap();
    assert!(matches!(last.values().as_slice(), [
        Record::Transcript(Transcript::ToolResult(third)),
        Record::Transcript(Transcript::ToolResult(fourth)),
        Record::Forensic(Forensic::Cancelled),
    ] if third.id == "c3" && fourth.id == "c4" && third.content == fourth.content
        && third.content == "[EXARCH // No result: the deliberation ended before this call ran.]"));
    assert!(settle_next(&mut session.mailbox));
    let exchange = session.take_exchange().expect("a fresh exchange");
    assert!(!exchange.is_cancelled());
    let outcome = session.deliberate(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let mut texts = shown(&session);
    texts.retain(|text| !text.starts_with("[EXARCH"));
    assert_eq!(texts, ["go", "queued prompt\nfresh prompt", "answered"]);
}

#[test]
fn a_mid_exchange_input_segment_commits_all_steering_on_one_line() {
    for surface in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        session.seed("go".into());
        let exchange = session.take_exchange().expect("the seed is taken");
        let worker = helper_of(&session.fleet, &session.mailbox, "worker");
        let retired = torn_down(&[]);
        session.body.nursery.adopt((*worker).clone(), retired);
        let address = session.mailbox.address();
        address.say("before").unwrap();
        if surface {
            address.post_surface(session.generation(), None, vec![]);
        } else {
            worker
                .mailbox
                .deliver_report(Status::Failed(Cause::NoReply))
                .unwrap();
        }
        address.say("after").unwrap();
        let expected = address.queued_posts();
        let done = "r1: exarch-agents `reply 'done'";
        run_script(&mut session, calling(&[&["c1: 1"], &[done]]));
        let outcome = session.deliberate(&exchange);
        assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
        let durable = commits(session.emitter());
        let result = |commit: &Commit| {
            matches!(commit.records().first.value(),
                Record::Transcript(Transcript::ToolResult(result)) if result.id == "c1")
        };
        let at = durable.iter().position(result).unwrap();
        let take = durable[at + 1].values();
        let [
            Record::Control(Control::Taken { posts }),
            Record::Transcript(Transcript::Steering {
                text: before,
                voice: Voice::Human,
                ..
            }),
            display @ ..,
            Record::Transcript(Transcript::Steering {
                text: notice,
                voice: Voice::Relay,
                ..
            }),
            Record::Transcript(Transcript::Steering {
                text: after,
                voice: Voice::Human,
                ..
            }),
        ] = take.as_slice()
        else {
            panic!("the notice must land between the human posts: {take:?}");
        };
        assert!(posts.iter().eq(&expected));
        assert_eq!((before.as_str(), after.as_str()), ("before", "after"));
        if surface {
            assert!(display.is_empty() && notice == "errand finished.");
        } else {
            assert!(
                matches!(display, [Record::Display(ViewEvent::SubagentDone { name, .. })] if name == "worker")
            );
            assert!(notice.contains("ended without calling `reply`"), "{notice}");
        }
    }
}

/// Arrivals vetted against a lost engine neither end the agent nor hide the
/// loss, and the next request meets a new engine.
#[test]
fn an_engine_lost_between_calls_is_replaced_before_the_next_request() {
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
    let mut session = hooked_trunk();
    let exchange = exchange(&mut session, "go");
    let transport = Arc::clone(session.engine().identity());
    AFTER_RESULT.set(Some(Box::new(move || {
        transport.disconnect(dropped());
    })));
    let done = DoneEvent {
        id: WorkerId(1),
        title: "boom".into(),
        elapsed_ms: 10,
        outcome: Done::Ok(()),
    };
    session
        .address()
        .post_surface(session.generation(), Some(done), vec![]);
    run_script(
        &mut session,
        calling(&[&["c1: 1"]]).then(Reply::text("recovered")),
    );
    let outcome = session.deliberate(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(session.generation(), 1);
    let replacing = |r: &Record| matches!(r, Record::Forensic(Forensic::EngineReplacing { cause }) if *cause == dropped());
    assert!(records(&session).iter().any(replacing));
}

/// A reply ends its exchange: helpers stay, input that came in the same batch
/// waits for the next exchange, and wakeups go.
#[test]
fn reply_boundary_preserves_input_and_helpers_but_invalidates_wakeups() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Source {
        Parent,
        Human,
        Wakeup,
        Report,
    }
    for source in [
        Source::Parent,
        Source::Human,
        Source::Wakeup,
        Source::Report,
    ] {
        let parent = hooked_trunk();
        let mut child = marshalled_child(&parent, "helper", "`inherit");
        let grandchild = helper_of(&parent.fleet, &child.mailbox, "grandchild");
        let retired = torn_down(&[]);
        child.body.nursery.adopt((*grandchild).clone(), retired);
        schedule(
            &mut child,
            crate::schedule::Trigger::After(Duration::from_hours(1)),
            "boundary delivery".into(),
            "follow-up".into(),
        );
        let recipient = child.address().clone();
        let helper = (*grandchild).clone();
        on_call(move || match source {
            Source::Parent => {
                let note = |_: Result<(), &crate::bus::Refused>| {
                    let text = "fixture message".into();
                    Forensic::SystemNote { text }.into()
                };
                let parent = recipient.parent().unwrap().clone();
                crate::bus::AgentAddress::new(parent, recipient.run().clone())
                    .as_owner()
                    .message(&recipient, "boundary delivery", note)
                    .unwrap();
            }
            Source::Human => {
                recipient.say("boundary delivery").unwrap();
            }
            Source::Wakeup => {
                let booked = recipient.inspect(|view| {
                    let next = view.schedules().get("follow-up").unwrap().next_unix_ms;
                    (view.schedules().booked("follow-up").unwrap(), next)
                });
                let (booking, at) = booked.unwrap();
                let text = "boundary delivery".into();
                let fired =
                    recipient
                        .as_owner()
                        .fire_schedule("follow-up", booking, at, None, text);
                assert!(fired.unwrap());
            }
            Source::Report => helper
                .as_owner()
                .deliver_report(Status::Failed(Cause::NoReply))
                .unwrap(),
        });
        run_script(
            &mut child,
            calling(&[
                &["first: exarch-agents `reply 'first'", "arrival: test-hook"],
                &["second: exarch-agents `reply 'second'"],
            ]),
        );
        take_task(&mut child.mailbox);
        let outcome = deliberate(&mut child, "original task");
        assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
        let first = Status::Replied(FOValue::String {
            value: "first".into(),
        });
        let reported = child
            .address()
            .inspect(|view| view.report() == Some(&first));
        assert!(reported.unwrap());
        assert!(grandchild.is_live(), "a reply does not dismiss helpers");
        assert!(schedules(&child).is_empty());
        let admitted = |child: &Agent, says: &str| {
            let texts = shown(child);
            texts.iter().any(|text| text.contains(says))
        };
        assert!(!admitted(&child, "boundary delivery") && !admitted(&child, "grandchild"));
        let queued = has_input(child.address());
        assert_eq!(queued, source != Source::Wakeup);
        if source != Source::Wakeup {
            let exchange = child.take_exchange().expect("live input survives reply");
            let outcome = child.deliberate(&exchange);
            assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
            let says = if source == Source::Report {
                "agent 'grandchild' failed after 0 secs: ended without calling `reply`"
            } else {
                "boundary delivery"
            };
            assert!(admitted(&child, says), "{source:?}");
        }
        assert!(child.is_ready());
    }
}

/// A model posted during a tool call serves the next request, not this one.
#[test]
fn a_model_posted_during_a_tool_serves_the_next_request() {
    use crate::provider::{Account, Choice, Pick, ProviderSource, Tuning};
    let mut session = hooked_trunk();
    let minted = calling(&[&["new: exarch-agents `reply 'new attempt'"]]);
    let fleet = Arc::get_mut(&mut session.fleet).expect("the unlaunched root owns its fleet");
    fleet.launch.policy.provider_source = Arc::new(ProviderSource::scripted([minted]));
    run_script(&mut session, calling(&[&["held: test-hook"]]));
    session.seed("begin on the old provider".into());
    let exchange = session.take_exchange().expect("the seed is taken");
    let old = session.address().inspect(|view| view.selected().clone());
    let (old, handle) = (old.unwrap(), session.address().clone());
    let tuning = Tuning {
        temperature: Some(0.7),
        ..Tuning::default()
    };
    let pick = Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "switched-model".into(),
            via: None,
        },
        tuning: tuning.clone(),
    };
    on_call(move || {
        handle.act(UserAction::Model(pick)).unwrap();
        assert_eq!(handle.queued(), ["/model switched-model"]);
        assert!(handle.inspect(|view| *view.selected() == old).unwrap());
    });
    let outcome = session.deliberate(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Replied)), "{outcome:?}");
    let records = records(&session);
    let steps = records.iter().filter_map(|record| match record {
        Record::Forensic(Forensic::TurnStarted { tuning, .. }) => Some(tuning.clone()),
        Record::Control(Control::ModelChanged { selected }) => {
            (selected.model == "switched-model").then(|| selected.tuning.clone())
        }
        _ => None,
    });
    assert!(steps.eq([Tuning::default(), tuning.clone(), tuning]));
}

#[test]
fn an_old_models_late_overflow_after_switch_records_nothing() {
    let mut session = trunk(false);
    let selected = crate::provider::ModelSelection::for_test("new-model");
    session.address().set_model_for_test(selected).unwrap();
    let before = session.run_dir().read(crate::record::RECORD).unwrap();
    let relieved = session.relieve(&SessionScope::default().child(), overflow(100), false);
    assert!(matches!(
        relieved,
        Err(Fault::Provider(ProviderError::Overflow { .. }))
    ));
    let after = session.run_dir().read(crate::record::RECORD).unwrap();
    assert_eq!(after, before);
}

#[test]
fn a_ring_pending_through_a_shell_call_is_answered_once_after_its_results() {
    let mut session = hooked_trunk();
    let address = session.address().clone();
    on_call(move || assert!(address.queued_posts().is_empty(), "a ring must not post"));
    run_script(
        &mut session,
        calling(&[&["hold: test-hook"]]).then(Reply::text("done")),
    );
    schedule(
        &mut session,
        crate::schedule::Trigger::At(jiff::Timestamp::now()),
        "wake after call".into(),
        "inside".into(),
    );
    // Pending from before the call; the deadline's own ring coalesces with it.
    session.body.schedules.ring("inside", session.address());
    let outcome = deliberate(&mut session, "go");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let records = records(&session);
    let at = |wanted: fn(&Record) -> bool| {
        let found = records
            .iter()
            .enumerate()
            .filter(|(_, record)| wanted(record));
        found.map(|(at, _)| at).collect::<Vec<_>>()
    };
    let results = at(|r| matches!(r, Record::Transcript(Transcript::ToolResult(_))));
    let fires = at(
        |r| matches!(r, Record::Control(Control::Posted(post)) if matches!(post.sender, Sender::Wakeup { .. })),
    );
    let steered = at(|r| {
        matches!(
            r,
            Record::Transcript(Transcript::Steering {
                voice: Voice::Wakeup,
                ..
            })
        )
    });
    let ([result], [fire], [steer]) = (&*results, &*fires, &*steered) else {
        panic!("one result, one wakeup, taken once: {records:?}");
    };
    assert!(result < fire && fire < steer);
    let before = commits(session.emitter()).len();
    session.fire_schedules().unwrap();
    assert_eq!(commits(session.emitter()).len(), before);
}

fn dispatched(records: &[Record]) -> Vec<&str> {
    let id = |record| match record {
        &Record::Transcript(Transcript::ToolDispatched { ref id }) => Some(id.as_str()),
        _ => None,
    };
    records.iter().filter_map(id).collect()
}

#[cfg(unix)]
#[test]
fn a_file_given_over_a_socket_is_kept_whole_though_the_script_deletes_its_own() {
    use crate::test_helper::{FakeFactory, Guest};
    let factory = FakeFactory::new([Guest::Spawns]);
    let (mut session, _scratch) =
        Agent::socket_for_test(crate::agent::TestLaunch::new("system"), factory);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("poster.pdf");
    let bytes: Vec<u8> = (0..=255).cycle().take(3 << 20).collect();
    std::fs::write(&file, &bytes).unwrap();
    let path = file.display();
    let give = format!("give: exarch-give #'{path}'#\n/bin/rm #'{path}'#");
    run_script(&mut session, calling(&[&[&give]]).then(Reply::text("done")));
    let outcome = deliberate(&mut session, "make a poster");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert!(!file.exists());
    let files = session.run_dir().dir(crate::app::FILES).unwrap();
    assert!(files.read("poster.pdf").unwrap() == bytes);
}

#[cfg(unix)]
#[test]
fn mid_run_loss_answers_the_untouched_suffix_together_with_or_without_replacement() {
    use crate::test_helper::{FakeFactory, Guest};
    for replace in [true, false] {
        let factory = FakeFactory::new([Guest::Spawns]);
        let mut launch = crate::agent::TestLaunch::new("system");
        launch.policy.returns = false;
        let (mut session, _scratch) = Agent::socket_for_test(launch, factory.clone());
        if !replace {
            session.losses = crate::agent::MAX_CONSECUTIVE_LOSSES;
        }
        let kill = format!(
            "killed: exarch-pins `set [key: \"mid\", body: `text [spans: [[role: `plain, text: \"kept\"]]]]\n\
             /bin/sh -c '[ \"$PPID\" != \"{}\" ] && kill -9 \"$PPID\"'",
            std::process::id()
        );
        let batch: &[&str] = &[&kill, "next: return 2", "last: return 3"];
        let script = if replace {
            calling(&[batch, &["fresh: 4"]]).then(Reply::text("recovered"))
        } else {
            calling(&[batch]).then(Reply::panicking())
        };
        run_script(&mut session, script);
        let outcome = deliberate(&mut session, "run the batch");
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
        let ran: &[&str] = if replace {
            &["killed", "fresh"]
        } else {
            &["killed"]
        };
        assert_eq!(dispatched(&records(&session)), ran);
        let commits = commits(session.emitter());
        let mut answers = commits.iter().map(Commit::values).filter(|line| {
            matches!(
                line.first(),
                Some(Record::Transcript(Transcript::ToolResult(_)))
            )
        });
        let killed = answers.next().unwrap();
        assert!(
            matches!(killed.as_slice(), [
                Record::Transcript(Transcript::ToolResult(killed)),
                Record::Display(ViewEvent::Verdict { verdict, .. }),
            ] if killed.id == "killed" && verdict.failed && killed.content.contains("TURN:")
                && killed.content.contains("Partial effects")),
            "{killed:?}"
        );
        let suffix = answers.next().unwrap();
        assert!(
            matches!(suffix.as_slice(), [
                Record::Transcript(Transcript::ToolResult(next)),
                Record::Transcript(Transcript::ToolResult(last)),
            ] if next.id == "next" && last.id == "last"
                && next.content == expected && last.content == expected),
            "{suffix:?}"
        );
        assert_eq!(answers.count(), usize::from(replace));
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
    let before = session.emitter().sync_count();
    session.run_batch(&exchange, calls).unwrap();
    assert_eq!(session.emitter().sync_count(), before);
    assert!(session.is_ready());
    assert_eq!(dispatched(&records(&session)), [] as [&str; 0]);
    let last = commits(session.emitter()).pop().unwrap();
    assert!(matches!(last.values().as_slice(), [
        Record::Transcript(Transcript::ToolResult(a)),
        Record::Transcript(Transcript::ToolResult(b)),
    ] if a.id == "a" && b.id == "b" && a.content == b.content
        && a.content == "the ral engine has ended"));
}

#[test]
fn a_fourth_loss_with_no_completed_run_between_ends_the_agent() {
    let mut session = Agent::for_test("system").unwrap();
    let lose = |session: &mut Agent| {
        session.engine().transport().disconnect(dropped());
        run_script(session, Script::new().then(Reply::text("ok")));
        deliberate(session, "at rest")
    };
    for _ in 0..2 {
        let ran = session.ral(&SessionScope::default().child(), "$[1 + 1]", 5);
        assert!(!ran.failed, "{}", ran.text);
        assert_eq!(session.losses, 0, "a completed run resets the count");
        for losses in 1..=3u8 {
            assert!(matches!(lose(&mut session), Ok(Outcome::Complete)));
            assert_eq!(session.losses, losses);
        }
    }
    assert!(matches!(lose(&mut session), Err(Fault::Disconnected(_))));
    assert!(session.live_engine().is_none());
}
