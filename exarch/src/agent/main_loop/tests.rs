use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::*;
use crate::exarchate::UserAction;
use crate::exarchate::{AgentAddress, SentStates, commits_after};
use crate::failure::WORKER_PANIC_PREFIX;
use crate::provider::Provider;
use crate::provider::scripted::{Reply, Script};
use crate::record::{AgentCommand, Control, Cursor, Record, Status, Transcript, ViewEvent, Voice};
use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, SessionScope};
use std::sync::Arc;
use std::time::Duration;

mod dismissal;
mod dispatch;
mod lifecycle;
mod probe;

fn human_exchange(agent: &mut Agent, text: &str) -> Result<Outcome, Cause> {
    if agent.address().parent().is_none() && agent.fleet.launch.policy.returns {
        agent.seed(text.into());
    } else {
        agent.address().say(text).unwrap();
    }
    let exchange = agent.take_exchange().expect("an input is taken up");
    agent.exchange(&exchange)
}

fn settle(agent: &mut Agent, last: Result<Outcome, Cause>) {
    assert!(
        matches!(agent.mailbox.wait(&status_of(last)), Next::Settled),
        "an empty job with no pending helpers settles"
    );
}

fn close(agent: &Agent) {
    agent.mailbox.close(Cause::Ended).unwrap();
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

fn records_since(agent: &Agent, since: Cursor) -> Vec<Record> {
    rows(commits_after(agent.emitter(), Some(since)))
}

#[test]
fn a_writer_failure_cuts_the_exarchate_and_does_not_manufacture_a_report() {
    let parent = trunk(false);
    let mut helper = parent.fresh_child().unwrap();
    take_task(&mut helper.mailbox);
    open_tool_batch(&mut helper, vec![ral_call("owed", "pwd")]);
    let bytes = helper.dir().read(crate::record::RECORD).unwrap();
    helper.emitter().fail_after(0);
    assert!(helper.abort_unready().is_err());
    assert!(!helper.address().is_live());
    assert!(!parent.address().is_live());
    assert_eq!(parent.address().queued_posts(), []);
    assert_eq!(helper.dir().read(crate::record::RECORD).unwrap(), bytes);
    let address = launch_child(&parent, helper, None);
    let [fault] = join_one(&parent.fleet, address.id())
        .try_into()
        .unwrap_or_else(|failures: Vec<_>| panic!("one writer failure: {failures:?}"));
    let (reason, failures) = until_died(&parent.fleet.exarchate, address.id());
    assert!(matches!(reason, Cause::Recording(_)), "{reason:?}");
    assert_eq!(failures, std::slice::from_ref(&fault));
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
    assert!(matches!(outcome, Ok(Outcome::Replied)));
}

#[test]
fn stop_after_a_mid_job_take_preserves_the_prompt_but_runs_no_turn() {
    let mut agent = Agent::for_test("system").unwrap();
    agent.address().say("initial job").unwrap();
    let _prior = take_job(&mut agent.mailbox).unwrap();
    agent.address().say("old").unwrap();
    agent.address().say("fragment").unwrap();
    let posts = agent.address().queued_posts();
    let since = here(&agent.fleet.exarchate);
    let before = agent.emitter().sync_count();
    let exchange = agent.take_exchange().unwrap();
    assert_eq!(agent.emitter().sync_count(), before);
    assert!(matches!(records_since(&agent, since).as_slice(), [
        Record::Control(Control::Taken { posts: taken }),
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, .. }),
    ] if taken.iter().copied().eq(posts) && text == "old\nfragment"));
    let since = here(&agent.fleet.exarchate);
    let job = agent
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    assert_eq!(agent.address().stop(job).unwrap(), Some(Vec::new()));
    agent.address().say("fresh").unwrap();
    assert!(matches!(agent.exchange(&exchange), Ok(Outcome::Cancelled)));
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert_eq!(agent.address().queued(), ["fresh"]);
    assert!(
        !records_since(&agent, since)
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
fn a_helper_without_a_reply_nudges_then_fails_once_quiesced() {
    let parent = trunk(false);
    let mut helper = parent.fresh_child().unwrap();
    let script = (0..4).fold(Script::new(), |script, _| {
        script.then(Reply::text("prose, no reply"))
    });
    set_provider(&mut helper, scripted("test-model", script));
    let since = here(&helper.fleet.exarchate);
    let exchange = helper.take_exchange().expect("the birth task");
    let outcome = helper.exchange(&exchange);
    assert!(matches!(outcome, Ok(Outcome::Complete)));
    settle(&mut helper, outcome);
    let report = helper.address().inspect(|view| view.report().cloned());
    assert_eq!(report.unwrap(), Some(Status::Failed(Cause::NoReply)));
    let records = records_since(&helper, since);
    let nudge = |r: &Record| matches!(r, Record::Forensic(Forensic::Nudge { .. }));
    let prompt = |r: &Record| matches!(r, Record::Transcript(Transcript::UserPrompt { .. }));
    assert_eq!(count(&records, nudge), 3);
    assert_eq!(count(&records, is_nudge), 3);
    assert_eq!(count(&records, prompt), 1);
    close(&helper);
}

/// Whatever breaks it, four times in a row is the end; the script has no fifth
/// answer. A call that ran begins the count anew.
#[test]
fn an_agent_that_runs_nothing_quiesces_and_says_so() {
    let cut = || Reply::cut(vec![ral_call("c", "1")]);
    let unknown = || {
        let mut call = ral_call("c", "1");
        call.fn_name = "bash".into();
        Reply::tool_calls(vec![call])
    };
    let mut agent = trunk(false);
    let since = here(&agent.fleet.exarchate);
    let script = Script::new()
        .then(cut())
        .then(unknown())
        .then(Reply::tool_calls(vec![ral_call("c", "1")]))
        .then(cut())
        .then(unknown())
        .then(Reply::empty())
        .then(cut());
    set_provider(&mut agent, scripted("test-model", script));
    let _ = human_exchange(&mut agent, "write it all");
    let records = records_since(&agent, since);
    assert_eq!(
        count(&records, is_nudge),
        3,
        "a refused call says why itself"
    );
    let stopped = |r: &Record| matches!(r, Record::Forensic(Forensic::Error { text }) if text.starts_with("the agent stopped: "));
    assert_eq!(count(&records, stopped), 1);
}

/// It holds no tool to be steered to, but is told that there is none.
#[test]
fn a_chat_that_calls_a_tool_goes_on_in_words() {
    let mut chat = chat_trunk();
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("c", "1")]))
        .then(Reply::text("in words"));
    set_provider(&mut chat, scripted("test-model", script));
    let _ = human_exchange(&mut chat, "hello");
    let messages = format!("{:?}", chat.rendered_messages());
    assert!(messages.contains("in words"), "{messages}");
}

#[test]
fn a_provider_panic_quiesces_and_does_not_prevent_a_later_reply() {
    let mut agent = Agent::for_test("system").unwrap();
    let emitter = agent.emitter().clone();
    let script = Script::new().then(Reply::empty().meanwhile(move || {
        emitter.transient(Transient::Token("half".into()));
        panic!("scripted host panic");
    }));
    set_provider(&mut agent, scripted("test-model", script));
    let since = here(&agent.fleet.exarchate);
    let panicked = human_exchange(&mut agent, "crash");
    assert!(
        matches!(&panicked, Err(Cause::Panicked(text)) if text.starts_with(WORKER_PANIC_PREFIX))
    );
    assert!(agent.is_ready());
    let live = (agent.fleet.exarchate.live())
        .look(|state| state.agents.changed(&mut SentStates::default()));
    assert!(live.iter().all(|update| update.answer.add.is_empty()));
    settle(&mut agent, panicked);
    set_provider(&mut agent, replying(&["42"]));
    let recovered = human_exchange(&mut agent, "recover");
    assert!(matches!(recovered, Ok(Outcome::Replied)));
    let told = |r: &Record| matches!(r, Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX));
    assert_eq!(count(&records_since(&agent, since), told), 1);
}

#[test]
fn the_pin_reminder_continues_the_prompt_only_once_and_never_in_chat() {
    let mut agent = trunk(false);
    let since = here(&agent.fleet.exarchate);
    agent.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[role: `plain, text: "ship the reminder"]]]]"#,
        5,
    );
    let script = Script::new()
        .then(Reply::text("working"))
        .then(Reply::text("still working"));
    set_provider(&mut agent, scripted("test-model", script));
    let _ = human_exchange(&mut agent, "continue");
    assert_eq!(count(&records_since(&agent, since), is_nudge), 1);
    let messages = serde_json::to_string(&agent.rendered_messages()).unwrap();
    assert!(messages.contains("There is pinned state: ship the reminder"));

    let mut chat = chat_trunk();
    let since = here(&chat.fleet.exarchate);
    let script = Script::new().then(Reply::empty());
    set_provider(&mut chat, scripted("test-model", script));
    let _ = human_exchange(&mut chat, "hello");
    assert_eq!(count(&records_since(&chat, since), is_nudge), 0);
}

/// A finished worker brings nobody back, claimed or not.
#[test]
fn a_finished_worker_leaves_the_empty_answer_to_be_nudged() {
    let mut agent = trunk(false);
    let spawned = agent.ral(
        &SessionScope::default().child(),
        "let h = spawn 'done' { return 1 }",
        5,
    );
    assert!(!spawned.failed, "{}", spawned.text);
    // Its completion is the input of the exchange under test.
    ral_core::test_helper::eventually(Duration::from_secs(10), || {
        (!agent.address().queued_posts().is_empty()).then_some(())
    })
    .unwrap();
    let since = here(&agent.fleet.exarchate);
    let script = Script::new().then(Reply::empty()).then(Reply::text("said"));
    set_provider(&mut agent, scripted("test-model", script));
    let exchange = agent.take_exchange().expect("the completion is taken up");
    let _ = agent.exchange(&exchange);
    assert_eq!(count(&records_since(&agent, since), is_nudge), 1);
}

/// The words were said, so the exchange is over, whatever became of the link.
#[cfg(unix)]
#[test]
fn an_answer_over_a_silent_link_waits_for_no_shell_and_is_not_nudged() {
    use crate::test_helper::{FakeFactory, Guest};
    use std::sync::atomic::{AtomicBool, Ordering};
    let frozen = Arc::new(AtomicBool::new(false));
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen))]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    let (mut agent, _scratch) = Agent::socket_for_test(launch, factory);
    let pin =
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[role: `plain, text: "none"]]]]"#;
    assert!(!agent.ral(&SessionScope::default().child(), pin, 5).failed);
    let script = Script::new().then(Reply::text("said"));
    set_provider(&mut agent, scripted("test-model", script));
    let since = here(&agent.fleet.exarchate);
    frozen.store(true, Ordering::SeqCst);
    agent.address().say("go on").unwrap();
    let exchange = agent.take_exchange().expect("an input is taken up");
    std::thread::scope(|threads| {
        let (over, ended) = std::sync::mpsc::channel();
        let stop = exchange.node();
        threads.spawn(move || {
            let ended = ended.recv_timeout(Duration::from_secs(10));
            stop.cancel(CancelCause::Interrupted);
            assert!(ended.is_ok(), "the exchange waits for the shell");
        });
        let _ = agent.exchange(&exchange);
        over.send(()).unwrap();
    });
    frozen.store(false, Ordering::SeqCst);
    assert_eq!(count(&records_since(&agent, since), is_nudge), 0);
}

/// Whether its result was claimed is asked of the shell, and told all the same.
#[cfg(unix)]
#[test]
fn a_notice_over_a_silent_link_is_taken_up_without_waiting_for_the_shell() {
    use crate::test_helper::{FakeFactory, Guest};
    use std::sync::atomic::{AtomicBool, Ordering};
    let frozen = Arc::new(AtomicBool::new(false));
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen))]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    let (mut agent, _scratch) = Agent::socket_for_test(launch, factory);
    let spawn = "let h = spawn 'done' { return 1 }";
    assert!(!agent.ral(&SessionScope::default().child(), spawn, 5).failed);
    ral_core::test_helper::eventually(Duration::from_secs(10), || {
        (!agent.address().queued_posts().is_empty()).then_some(())
    })
    .unwrap();
    frozen.store(true, Ordering::SeqCst);
    let began = std::time::Instant::now();
    let taken = agent.take_exchange().is_some();
    frozen.store(false, Ordering::SeqCst);
    assert!(taken);
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "it waits for the shell"
    );
}

#[test]
fn resume_rebooks_on_one_line_and_one_sync_per_booking() {
    let agent = Agent::for_test("system").unwrap();
    assert!(seen(&agent.fleet.exarchate, agent.id()).is_some());
    let now = jiff::Timestamp::now();
    let mut booking = None;
    for hours in [5, 6] {
        let at = now.checked_add(Duration::from_hours(hours)).unwrap();
        let since = here(&agent.fleet.exarchate);
        let before = agent.emitter().sync_count();
        agent
            .resume_at(at, Limit::Allowance, &SessionScope::default())
            .unwrap();
        assert_eq!(agent.emitter().sync_count() - before, 1);
        let commit = only_commit(&agent.fleet.exarchate, since);
        assert!(matches!(commit.values().as_slice(), [
            Record::Control(Control::Scheduled { label, schedule }), Record::Forensic(Forensic::SystemNote { .. }),
        ] if label == RESUME_LABEL && schedule.origin == ScheduleOrigin::ProviderReset && schedule.next_unix_ms == u64::try_from(at.as_millisecond()).unwrap()));
        assert_eq!(
            agent.emitter().sync_targets().last(),
            Some(&commit.number())
        );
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

/// A reset that fell due behind a prompt asks nothing once the prompt is answered.
#[test]
fn an_answer_retires_a_reset_wakeup_that_still_waits() {
    let mut agent = full(|_| Script::new().then(Reply::text("done")));
    let soon = crate::schedule::Trigger::After(Duration::from_hours(1));
    let origin = ScheduleOrigin::ProviderReset;
    let carry_on = "carry on".into();
    crate::agent::testkit::book(&agent.mailbox, &soon, carry_on, RESUME_LABEL, origin).unwrap();
    agent.address().say("a prompt").unwrap();
    let later = jiff::Timestamp::now()
        .checked_add(Duration::from_hours(2))
        .unwrap();
    agent.mailbox.fire_at(later).unwrap();
    assert_eq!(agent.address().queued_posts().len(), 2);
    let theirs = agent.take_exchange().expect("the prompt is taken up");
    let _ = agent.exchange(&theirs);
    assert_eq!(agent.address().queued_posts(), []);
}

#[test]
fn failed_payment_never_changes_a_fold_and_never_posts_to_the_parent() {
    for owed in [false, true] {
        let mut parent = trunk(false);
        let mut child = parent.fresh_child().unwrap();
        take_task(&mut child.mailbox);
        if !owed {
            let paid = Status::Replied(FOValue::Unit);
            child.mailbox.deliver_report(paid).unwrap();
            let _report = drain_one(&mut parent.mailbox);
        }
        let handle = child.address();
        let status = handle.inspect(|v| v.report().cloned()).unwrap();
        let bytes = child.dir().read(crate::record::RECORD).unwrap();
        child.emitter().fail_after(0);
        assert!(child.mailbox.deliver_report(Status::Stopped).is_err());
        assert_eq!(
            handle
                .inspect(|view| (view.report().cloned(), view.owes()))
                .unwrap(),
            (status, owed)
        );
        assert_eq!(parent.address().queued_posts(), []);
        assert!(!parent.address().is_live());
        assert_eq!(child.dir().read(crate::record::RECORD).unwrap(), bytes);
    }
}

#[test]
fn a_panic_under_the_exarchate_lock_cannot_replace_an_earlier_writer_failure() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let agent = trunk(false);
    let handle = agent.address();
    agent.emitter().fail_after(0);
    let text = "lost".into();
    let fault = agent
        .emitter()
        .emit(ViewEvent::Thinking { text })
        .unwrap_err();
    let poison = || handle.inspect(|_| panic!("poison after recording failed"));
    assert!(catch_unwind(AssertUnwindSafe(poison)).is_err());
    let now = handle.inspect(|_| ()).unwrap_err();
    assert_eq!(now.to_string(), fault.to_string());
}

fn claude(script: Script) -> Arc<Provider> {
    Arc::new(Provider::scripted("claude-opus-5-6", script).served_by("anthropic"))
}

/// A conversing root of some 26K tokens in a window of 64K, answered now by a
/// model whose cache would live an hour.
fn full(script: impl FnOnce(AgentAddress) -> Script) -> Agent {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.resume_on_reset = true;
    let mut agent = Agent::for_test_with(launch).unwrap();
    let script = script(agent.address().clone());
    set_provider(&mut agent, claude(script));
    agent
        .mailbox
        .narrow_window("claude-opus-5-6", 64_000)
        .unwrap();
    close_exchange(&mut agent, &"x".repeat(100_000), "read");
    agent.emitter().certify().unwrap();
    assert!(
        agent.asks_at().is_none(),
        "whoever opens an exarchate is there"
    );
    agent.body.nudges.question = IdleQuestion::Due(now_unix_ms());
    agent.mailbox.quiesced_with(Some(Instant::now()), false);
    agent
}

fn requests(agent: &Agent) -> usize {
    let started =
        |record: &&Record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. }));
    let commits = crate::exarchate::commits(agent.emitter());
    let records = commits.iter().flat_map(crate::record::Commit::values);
    records.filter(started).count()
}

fn echoes(script: Script, times: usize) -> Script {
    (0..times).fold(script, |script, i| {
        script.then(Reply::tool_calls(vec![ral_call(
            &format!("c{i}"),
            "echo hi",
        )]))
    })
}

/// Collect the model's tool results in order.
fn results(agent: &Agent) -> Vec<String> {
    let commits = crate::exarchate::commits(agent.emitter());
    let records = commits.iter().flat_map(crate::record::Commit::values);
    records
        .filter_map(|record| match record {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result.content.clone()),
            _ => None,
        })
        .collect()
}

/// A command that writes `to`.
fn writing(to: &std::path::Path) -> String {
    let to = ral_core::path::shown(to);
    format!("to-string written > {}", ral_core::syntax::quote_word(&to))
}

/// One gist over all that [`full`] holds.
const LIST: &str = "exarch-context `gist $[[[from: 1, to: 2, text: 'the x']]]";

#[test]
fn a_quiesced_agent_gives_its_list_and_makes_no_request_after_it() {
    let script = Script::new().then(Reply::tool_calls(vec![ral_call("c", LIST)]));
    let mut agent = full(|_| script);
    assert!(agent.asks_at().is_some());
    let exchange = agent.ask_quiesced().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    assert_eq!(requests(&agent), 1);
    assert!(agent.body.log.context().any_waiting());
    assert!(agent.asks_at().is_none(), "once while quiesced");
    let reading = agent.body.reading(&agent.reader(), Some(64_000));
    assert!(!reading.worth_asking(), "the gists suffice");
}

#[test]
fn a_quiesced_agent_can_only_enquire_of_its_context() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("made-by-nobody");
    let write = writing(&file);
    let answered = [
        "exarch-context `list",
        "exarch-context `read $[[from: 1, to: 1]]",
        "exarch-context `grep [pattern: 'read', over: `all]",
        LIST,
        "exarch-context `open $[[from: 1, to: 2]]",
    ];
    let start = "exarch-agents `start [prompt: 'go', name: 'x', type: `amnemon, \
                 grant: `inherit, model: `inherit]";
    let refused = [
        (write.as_str(), "does not allow write access"),
        ("spawn 'x' { return 1 }", "this run may start no worker"),
        (start, "only `exarch-context` is answered"),
        ("exarch-agents `list", "only `exarch-context` is answered"),
        (
            "exarch-schedules `add [trigger: `after '1h', label: 'x', prompt: 'y']",
            "only `exarch-context` is answered",
        ),
        (
            "exarch-pins `set [key: 'x', body: `text [spans: [[role: `plain, text: 'y']]]]",
            "only `exarch-context` is answered",
        ),
    ];
    let commands = answered
        .iter()
        .chain(refused.iter().map(|(command, _)| command));
    let calls = commands.enumerate();
    let calls = calls.map(|(i, command)| ral_call(&format!("c{i}"), command));
    let script = Script::new().then(Reply::tool_calls(calls.collect()));
    let mut agent = full(|_| script);
    let exchange = agent.ask_quiesced().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    let results = results(&agent);
    let (took, left) = results.split_at(answered.len());
    for (command, result) in answered.iter().zip(took) {
        assert!(result.contains("EXIT: 0"), "{command}: {result}");
    }
    assert_eq!(left.len(), refused.len());
    for ((command, why), result) in refused.iter().zip(left) {
        assert!(result.contains(why), "{command}: {result}");
    }
    assert!(!file.exists());
    assert!(agent.body.log.context().any_waiting(), "the list is taken");
    let bare =
        |view: &crate::exarchate::View<'_>| view.pins().is_empty() && view.schedules().is_empty();
    assert!(agent.address().inspect(|view| bare(view)).unwrap());
}

#[test]
fn a_quiesced_agent_reads_and_gives_lists_until_one_suffices() {
    let turns = [
        "exarch-context `read $[[from: 2, to: 2]]",
        "exarch-context `gist $[[[from: 2, to: 2, text: 'read it']]]",
        "exarch-context `read $[[from: 1, to: 2]]",
        LIST,
        "echo more",
    ];
    let script = turns.iter().fold(Script::new(), |script, command| {
        script.then(Reply::tool_calls(vec![ral_call("c", command)]))
    });
    let mut agent = full(|_| script);
    let exchange = agent.ask_quiesced().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    assert_eq!(requests(&agent), 4);
    assert!(agent.body.reading(&agent.reader(), Some(64_000)).suffices());
}

#[test]
fn a_stubborn_quiesced_agent_is_left_after_ten_requests() {
    let mut agent = full(|address| {
        let command = move || {
            drop(address.act(UserAction::Command(AgentCommand::Status { window: None })));
        };
        let first = Reply::tool_calls(vec![ral_call("c", "echo hi")]).meanwhile(command);
        echoes(Script::new().then(first), 10)
    });
    // Past the forced threshold, where other exchanges would nudge and copy.
    let window = agent.mailbox.narrow_window("claude-opus-5-6", 32_000);
    window.unwrap();
    agent.emitter().certify().unwrap();
    let exchange = agent.ask_quiesced().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    assert_eq!(requests(&agent), 10);
    let context = agent.body.log.context();
    assert!(!context.any_waiting() && context.answered_at().is_some());
}

#[test]
fn a_person_who_comes_meanwhile_cuts_it_and_is_answered_with_every_power() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asked-for");
    let theirs = [
        ral_call("name", "let mine = 1"),
        ral_call("use", &format!("{}; return $mine", writing(&file))),
        ral_call("pin", "exarch-pins `list"),
    ];
    let mut agent = full(|address| {
        let cut = Reply::tool_calls(vec![ral_call("cut", LIST)])
            .meanwhile(move || drop(address.say("I am back")));
        let script = Script::new()
            .then(cut)
            .then(Reply::tool_calls(theirs.into()));
        echoes(script, 10).then(Reply::text("hello"))
    });
    let nudged = agent.ask_quiesced().unwrap().expect("worth asking");
    let outcome = agent.exchange(&nudged);
    assert!(matches!(outcome, Ok(Outcome::Cancelled)));
    assert_eq!(requests(&agent), 1);
    assert!(!agent.body.log.context().any_waiting(), "the list is cut");
    let theirs = agent.take_exchange().expect("the prompt is taken up");
    let _ = agent.exchange(&theirs);
    assert_eq!(requests(&agent), 13, "without a bound");
    assert_eq!(std::fs::read(&file).unwrap(), b"written");
    assert!(
        results(&agent)[1..]
            .iter()
            .all(|told| told.contains("EXIT: 0"))
    );
    assert_eq!(agent.address().queued_posts(), []);
    assert!(agent.asks_at().is_some(), "quiesced anew");
}

#[test]
fn a_refusal_met_unattended_books_no_resume_and_copies_nothing() {
    let hours = Duration::from_hours(5);
    let limit = || {
        ProviderError::Refused(crate::provider::Refusal {
            resets_at: Some(jiff::Timestamp::now().checked_add(hours).unwrap()),
            ..crate::provider::Refusal::for_test(Limit::Allowance, None)
        })
    };
    let mut agent = full(|_| Script::new().then(Reply::error(limit())));
    let exchange = agent.ask_quiesced().unwrap().expect("worth asking");
    let _ = agent.exchange(&exchange);
    let booked = |agent: &Agent| {
        let booked = agent
            .address()
            .inspect(|view| view.schedules().booked(RESUME_LABEL));
        booked.unwrap().is_some()
    };
    assert!(!booked(&agent));

    let overflow = ProviderError::Overflow {
        model: "claude-opus-5-6".into(),
        provider: None,
        sent: None,
        limit: None,
        listed: None,
        cause: Box::new(service_response(400, "prompt is too long")),
    };
    let mut crowded = full(|_| Script::new().then(Reply::error(overflow)));
    let exchange = crowded.ask_quiesced().unwrap().expect("worth asking");
    let _ = crowded.exchange(&exchange);
    assert_eq!(requests(&crowded), 1);
    let kept = crowded.body.log.context().answered_at();
    assert!(kept.is_some(), "nothing is copied for nobody");

    assert_eq!(
        agent.body.nudges.question,
        IdleQuestion::Quiet,
        "and nothing is asked again"
    );
    let stopped = SessionScope::default().child();
    stopped.cancel(CancelCause::Interrupted);
    agent.record_failure(&limit(), &stopped).unwrap();
    assert!(!booked(&agent), "a stopped agent does not come back");
    let stands = SessionScope::default();
    agent.record_failure(&limit(), &stands).unwrap();
    assert!(booked(&agent), "as it would for a person");

    for (reply, left) in [(Reply::stopped("half"), true), (Reply::text("back"), false)] {
        set_provider(&mut agent, claude(Script::new().then(reply)));
        let _ = human_exchange(&mut agent, "go on");
        assert_eq!(booked(&agent), left);
    }
}

#[test]
fn nobody_is_asked_without_a_cache_a_tool_or_a_need() {
    let parent = trunk(false);
    for mut agent in [trunk(true), chat_trunk(), parent.fresh_child().unwrap()] {
        set_provider(&mut agent, claude(Script::new()));
        close_exchange(&mut agent, "one", "two");
        agent.body.nudges.question = IdleQuestion::Due(now_unix_ms());
        assert!(agent.asks_at().is_none());
    }
    let mut unsaid = full(|_| Script::new());
    set_provider(&mut unsaid, scripted("glm-6", Script::new()));
    assert!(unsaid.asks_at().is_none(), "no service says how long");

    let mut small = full(|_| Script::new());
    small.body.log.rewind(1).unwrap();
    close_exchange(&mut small, "one", "two");
    small.emitter().certify().unwrap();
    assert!(small.ask_quiesced().unwrap().is_none(), "little to shorten");
    assert_eq!(
        small.body.nudges.question,
        IdleQuestion::Quiet,
        "one look each time it quiesces"
    );

    let mut slept = full(|_| Script::new());
    heard(&mut slept, 61);
    assert!(slept.ask_quiesced().unwrap().is_none(), "the cache is gone");
    assert_eq!(slept.body.nudges.question, IdleQuestion::Quiet);

    let mut edited = full(|_| Script::new());
    assert!(edited.asks_at().is_some());
    heard(&mut edited, 1);
    edited.body.fold(0, None).unwrap();
    assert!(edited.asks_at().is_none(), "another beginning, uncached");

    let mut met = full(|_| Script::new());
    let _ = met.address().say("I am back").unwrap();
    assert!(met.ask_quiesced().unwrap().is_none(), "somebody has come");
}

/// The provider heard this agent's last request so many minutes ago.
fn heard(agent: &mut Agent, minutes: u64) {
    let selected = agent.body.client.selected().clone();
    let at = now_unix_ms() - minutes * 60_000;
    agent.body.gauges.request_answered(&selected, at);
}

/// The person stops the agent once `text` has come.
fn stopped(address: AgentAddress, text: &str) -> Script {
    let stop = move || assert!(address.stop_current());
    Script::new().then(Reply::stopped(text).meanwhile(stop))
}

/// The minutes until this agent is asked, to the nearest.
fn asks_in_minutes(agent: &Agent) -> Option<u64> {
    let wait = agent.asks_at()?.saturating_duration_since(Instant::now());
    Some((wait.as_secs() + 30) / 60)
}

/// By the age of the cache at the prompt, what came before the stop, and the
/// minutes until the question.
#[test]
fn a_stop_is_followed_by_the_question_before_the_cache_expires() {
    for (age, text, wait) in [
        (26, "", Some(14)),
        (26, "half an answer", Some(25)),
        (61, "half an answer", Some(25)),
        (61, "", None),
    ] {
        let mut agent = full(|address| stopped(address, text));
        heard(&mut agent, age);
        let outcome = human_exchange(&mut agent, "go");
        assert!(matches!(outcome, Ok(Outcome::Cancelled)));
        assert_eq!(asks_in_minutes(&agent), wait, "{age}, {text:?}");
    }
    for (text, wait) in [("half an answer", Some(25)), ("", None)] {
        let mut unheard = full(|address| stopped(address, text));
        unheard.body.log.rewind(1).unwrap();
        let _ = human_exchange(&mut unheard, "the first prompt");
        assert_eq!(asks_in_minutes(&unheard), wait, "{text:?}");
    }
}

/// The prompt's own fold gave the request another beginning, and no answer says
/// that the provider has it.
#[test]
fn a_prompt_that_folded_and_was_stopped_unheard_is_followed_by_no_question() {
    let mut agent = full(|address| stopped(address, ""));
    agent.body.log.gist(&[(2, 2, "read it")]).unwrap();
    let elsewhere = crate::provider::ModelSelection::for_test("another-model");
    agent
        .body
        .gauges
        .request_answered(&elsewhere, now_unix_ms());
    let _ = human_exchange(&mut agent, "go");
    assert!(
        !agent.body.log.context().any_waiting(),
        "folded for the prompt"
    );
    assert!(matches!(agent.body.nudges.question, IdleQuestion::Due(_)));
    assert!(agent.asks_at().is_none());
}

#[test]
fn a_failure_is_followed_by_no_question() {
    let failed = || {
        Reply::error(ProviderError::Transient {
            cause: crate::failure::ServiceFailure::new("timed out"),
            attempts: 3,
        })
    };
    let mut refused = full(|_| Script::new().then(failed()));
    let _ = human_exchange(&mut refused, "go");
    assert_eq!(refused.body.nudges.question, IdleQuestion::Quiet);

    let script = |_| Script::new().then(Reply::text("working")).then(failed());
    let mut carried = full(script);
    let pin =
        "exarch-pins `set [key: 'goal', body: `text [spans: [[role: `plain, text: 'ship it']]]]";
    let _ = carried.ral(&SessionScope::default().child(), pin, 5);
    let _ = human_exchange(&mut carried, "go");
    assert_eq!(requests(&carried), 2, "the pin carries it on");
    assert_eq!(carried.body.nudges.question, IdleQuestion::Quiet);
}

/// The stopped prompt is a row of the table, and not in hand; the question that
/// is itself stopped is not asked again.
#[test]
fn the_question_after_a_stop_says_so() {
    for stop in [true, false] {
        let mut agent = full(|address| {
            let first = if stop {
                stopped(address.clone(), "half an answer")
            } else {
                Script::new().then(Reply::text("an answer"))
            };
            let again = Reply::stopped("").meanwhile(move || assert!(address.stop_current()));
            first.then(again)
        });
        let outcome = human_exchange(&mut agent, "drop the table");
        settle(&mut agent, outcome);
        agent.emitter().certify().unwrap();
        agent.mailbox.quiesced_with(Some(Instant::now()), false);
        let question = agent.ask_quiesced().unwrap().expect("worth asking");
        let messages = agent.rendered_messages();
        let [.., table, notice] = &messages[..] else {
            panic!("the question is two messages");
        };
        let text = |message: &genai::chat::ChatMessage| {
            message.content.first_text().unwrap_or_default().to_string()
        };
        assert_eq!(table.role, genai::chat::ChatRole::User);
        assert_eq!(notice.role, genai::chat::ChatRole::System);
        let (table, notice) = (text(table), text(notice));
        assert_eq!(
            notice.contains("The last prompt was stopped."),
            stop,
            "{notice}"
        );
        assert!(table.contains("\"drop the table\""), "{table}");
        assert!(!table.contains("in hand"), "{table}");
        let outcome = agent.exchange(&question);
        assert!(matches!(outcome, Ok(Outcome::Cancelled)));
        assert_eq!(
            agent.body.nudges.question,
            IdleQuestion::Quiet,
            "one each time it quiesces"
        );
    }
}

/// Through the agent's own loop, its time come: one question, and then it
/// stays quiesced until somebody writes.
#[test]
fn a_quiesced_agent_asks_once_and_then_answers_whoever_comes() {
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("c", LIST)]))
        .then(Reply::text("hello"));
    let mut agent = full(|_| script);
    heard(&mut agent, 25);
    agent.body.nudges.question = IdleQuestion::Due(now_unix_ms() - 25 * 60_000);
    let (emitter, address) = (agent.emitter().clone(), agent.address().clone());
    let asked = || {
        let commits = crate::exarchate::commits(&emitter);
        let records = commits.iter().flat_map(crate::record::Commit::values);
        let started = |r: &&Record| matches!(r, Record::Forensic(Forensic::TurnStarted { .. }));
        records.filter(started).count()
    };
    let quiesced = || address.inspect(|view| view.mail().job().is_none()).unwrap();
    let settled = |times| {
        let reached = || (asked() == times && quiesced()).then_some(());
        ral_core::test_helper::eventually(Duration::from_secs(20), reached)
    };
    let host = host(agent);
    assert!(settled(1).is_some(), "the question");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(asked(), 1, "one each time it quiesces");
    address.say("I am back").unwrap();
    assert!(settled(2).is_some(), "their prompt");
    drop(host);
}

#[test]
fn a_post_to_the_parent_quiets_the_nudge_and_pays_unless_the_job_failed() {
    let failed = ProviderError::silent("test", "m");
    let replied = |value: &str| {
        Some(Status::Replied(FOValue::String {
            value: value.into(),
        }))
    };
    let then = |reply| Script::new().then(reply);
    let done = || then(Reply::text("done"));
    let reply = Reply::tool_calls(vec![ral_call("r", "exarch-agents `reply asked")]);
    let found = "@exarch found";
    for (script, change, paid) in [
        (done(), "", replied(found)),
        // The payment is by the reading of the attempt, not by the board.
        (then(Reply::empty()), "shut after", replied(found)),
        (then(Reply::error(failed)), "", None),
        (done(), "stop", Some(Status::Stopped)),
        (done().then(reply), "shut before", replied("asked")),
    ] {
        let parent = trunk(false);
        let mut helper = parent.fresh_child().unwrap();
        set_provider(&mut helper, scripted("m", script));
        let exchange = helper.take_exchange().expect("the task is taken up");
        let _ = post(&helper.mailbox, parent.address(), "found");
        match change {
            "stop" => assert!(helper.address().stop_current()),
            "shut before" => helper.address().exarchate().board().shut(),
            _ => {}
        }
        let ended = helper.exchange(&exchange);
        if change == "shut after" {
            helper.address().exarchate().board().shut();
        }
        settle(&mut helper, ended);
        let report = helper.address().inspect(|view| view.report().cloned());
        match (report.unwrap().unwrap(), paid) {
            (Status::Failed(Cause::Provider { .. }), None) => {}
            (status, paid) => assert_eq!(Some(status), paid, "{change}"),
        }
    }
}
