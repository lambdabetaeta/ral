//! Whole deliberations against a scripted provider, by what they commit.

use super::*;
use crate::agent::testkit::{here, records_after};
use crate::exarchate::{LineUpdate, commits};
use crate::provider::EMPTY_ASSISTANT_STUB;
use crate::record::{AgentState, Author, Cursor, Recorded};
use genai::chat::ChatRole;

struct Drive {
    outcome: Result<Outcome, Fault>,
    facts: Vec<Record>,
}

/// Run one exchange against `script`, and read what was recorded past `since`, moving it on.
fn drive(session: &mut Agent, since: &mut Cursor, prompt: &str, script: Script) -> Drive {
    run_script(session, script);
    let outcome = deliberate(session, prompt);
    let facts = records_after(&session.fleet.exarchate, *since);
    *since = here(&session.fleet.exarchate);
    assert!(session.is_ready());
    assert_admissible(session);
    Drive { outcome, facts }
}

/// A strict backend rejects an empty assistant message.
fn assert_admissible(session: &Agent) {
    for m in sent(session) {
        let json = serde_json::to_string(&m).expect("a committed message serialises");
        assert!(
            m.role != ChatRole::Assistant || !m.content.is_empty(),
            "{json}"
        );
    }
}

/// Also the calls that came whole: what follows them is not known.
#[test]
fn a_broken_answer_runs_none_of_its_calls_and_answers_each() {
    let calls = || vec![ral_call("c1", "1"), ral_call("c2", "2")];
    let stopping = |reason: &str| Reply::tool_calls(calls()).stopping(reason.to_owned().into());
    for (reply, cut) in [
        (Reply::cut(calls()), true),
        (stopping("refusal"), false),
        (stopping("error"), false),
        (stopping("of no document"), false),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        let mut since = here(&session.fleet.exarchate);
        let script = Script::new().then(reply);
        let Drive { outcome, facts, .. } = drive(&mut session, &mut since, "go", script);
        assert!(match outcome {
            Err(Fault::Provider(ProviderError::Truncated { .. })) => cut,
            Ok(Outcome::Stopped { .. }) => !cut,
            _ => false,
        });
        assert_eq!(dispatched(&facts), [""; 0]);
        let told = |fact: &&Record| {
            matches!(fact, Record::Transcript(Transcript::ToolResult(result))
                if result.content == BROKEN_OFF)
        };
        assert_eq!(facts.iter().filter(told).count(), 2);
    }
}

/// The prose shown so far stands as the answer, told to be stopped, on the one
/// line that says it was; thoughts alone leave only that.
#[test]
fn a_stop_in_mid_answer_keeps_the_prose_that_was_shown() {
    const SAID: &str = "half an answer";
    const TOLD: &str = "Your answer was stopped here, before its end.";
    for (reply, prose) in [
        (Reply::stopped(SAID), Some(SAID)),
        (Reply::stopped("").thinking("weighing"), None),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        run_script(
            &mut session,
            Script::new().then(reply).then(Reply::text("ok")),
        );
        let outcome = deliberate(&mut session, "first");
        assert!(matches!(outcome, Ok(Outcome::Cancelled)), "{outcome:?}");
        let marked = |commit: &Commit| {
            let records = commit.records();
            records
                .iter()
                .any(|r| matches!(r.value(), Record::Forensic(Forensic::Cancelled)))
        };
        let stopped = commits(session.emitter()).into_iter().find(marked);
        let stopped: Vec<_> = stopped
            .expect("a marked line")
            .into_records()
            .into_iter()
            .map(Recorded::into_value)
            .collect();
        match prose {
            Some(_) => assert!(matches!(&stopped[..], [
                Record::Transcript(Transcript::AssistantMessage { stop_reason: None, .. }),
                Record::Transcript(Transcript::Notice { text }),
                Record::Forensic(Forensic::Cancelled),
            ] if text == TOLD)),
            None => assert!(matches!(
                &stopped[..],
                [Record::Forensic(Forensic::Cancelled)]
            )),
        }
        deliberate(&mut session, "next").unwrap();
        let said = prose.into_iter().flat_map(|prose| [prose, TOLD]);
        let sent: Vec<_> = std::iter::once("first")
            .chain(said)
            .chain(["next", "ok"])
            .collect();
        assert_eq!(shown(&session), sent);
    }
}

#[test]
fn empty_reply_commits_a_stub_not_empty_content() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    let script = Script::new().then(Reply::empty());
    let Drive { outcome, .. } = drive(&mut session, &mut since, "say nothing", script);
    assert!(matches!(outcome, Ok(Outcome::Empty)), "{outcome:?}");
    assert_eq!(shown(&session), ["say nothing", EMPTY_ASSISTANT_STUB]);
}

/// `test-model` has no known window, so 128K is assumed. An agent without tools
/// is not nudged: past the forced threshold, lines are copied over the oldest turns, before
/// the request and without one of their own, and the log stays whole. A gist
/// over them takes their place at the next fold.
#[test]
fn copied_lines_stand_for_the_oldest_turns_until_a_gist_does() {
    let mut session = chat_trunk();
    let mut since = here(&session.fleet.exarchate);
    let (first, second) = bulky();
    for prompt in [&first, &second] {
        let script = Script::new().then(Reply::text("ack"));
        let Drive { outcome, .. } = drive(&mut session, &mut since, prompt, script);
        assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    }
    let sent = shown(&session);
    let [copied, .., kept, ack] = sent.as_slice() else {
        panic!("copied lines and the recent exchange: {}", sent.len());
    };
    assert!(!sent.contains(&first));
    assert!(
        copied.starts_with("[EXARCH // Turns 1–2, 2")
            && copied.contains(" UTC, in lines copied by exarch"),
        "{copied:.400}"
    );
    assert_eq!((kept, ack.as_str()), (&second, "ack"));
    let log = records(&session);
    assert!(log.iter().any(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { text, .. }) if *text == first)));
    assert_eq!(lists(&log), [Author::Copied]);
    assert!(!log.iter().any(nudged));

    session.body.log.gist(&[(1, 2, "my own words")]).unwrap();
    assert_eq!(&shown(&session)[0], copied, "a gist waits");
    session.body.log.fold(0, None).unwrap();
    let now = &shown(&session)[0];
    assert!(now.contains("in your own words") && now.contains("my own words"));
}

#[test]
fn a_waiting_gist_that_halves_what_stands_folds_and_nothing_is_copied() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    let (first, second) = bulky();
    let script = Script::new().then(Reply::text("ack"));
    let _ = drive(&mut session, &mut since, &first, script);
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    let script = Script::new().then(Reply::text("ack"));
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, &second, script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let folds = |record: &&Record| matches!(record, Record::Transcript(Transcript::Folded { .. }));
    assert_eq!(facts.iter().filter(folds).count(), 1);
    assert_eq!(lists(&facts), [Author::Agent]);
    assert!(!facts.iter().any(nudged), "the fold suffices");
    assert!(shown(&session)[0].contains("in your own words"));
}

/// Two prompts, the second of which tips the history past the threshold.
fn bulky() -> (String, String) {
    (
        format!("EXCHANGE1 {}", "x".repeat(450_000)),
        format!("EXCHANGE2 {}", "y".repeat(150_000)),
    )
}

/// Whose words each recorded list of gists holds.
fn lists(records: &[Record]) -> Vec<Author> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::Gisted { gists }) => Some(gists.first.by),
            _ => None,
        })
        .collect()
}

fn nudged(record: &Record) -> bool {
    matches!(record, Record::Forensic(Forensic::Nudge { cause, .. }) if cause == "context pressure")
}

/// Recorded context events in order: full or short nudges, requests, gists, and folds.
fn told(records: &[Record]) -> Vec<&'static str> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Forensic(Forensic::TurnStarted { .. }) => Some("ask"),
            Record::Transcript(Transcript::Notice { text }) if text.contains("A gist covers") => {
                Some("full")
            }
            Record::Transcript(Transcript::Notice { text }) if text.contains("Your context") => {
                Some("line")
            }
            Record::Transcript(Transcript::Gisted { gists }) => Some(match gists.first.by {
                Author::Agent => "gists",
                Author::Copied => "copied",
            }),
            Record::Transcript(Transcript::Folded { .. }) => Some("fold"),
            _ => None,
        })
        .collect()
}

/// Tool turns and a closing reply, their requests measured at `tokens` in turn.
fn measured_at(tokens: &[u64]) -> Script {
    let (&last, calls) = tokens.split_last().expect("a closing reply");
    calls
        .iter()
        .enumerate()
        .fold(Script::new(), |script, (i, &tokens)| {
            let call = ral_call(&format!("c{i}"), "1");
            script.then(Reply::tool_calls(vec![call]).input(tokens))
        })
        .then(Reply::text("done").input(last))
}

#[test]
fn an_ignored_nudge_is_repeated_with_a_tenth_more_and_not_before() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    let script = measured_at(&[70_000, 70_000, 75_000, 81_000, 81_000, 81_000]);
    let Drive { facts, .. } = drive(&mut session, &mut since, "work", script);
    let expected = ["ask", "full", "ask", "ask", "ask", "line", "ask", "ask"];
    assert_eq!(told(&facts), expected);
}

#[test]
fn past_the_forced_threshold_two_nudges_and_then_copied_lines() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    for _ in 0..3 {
        close_exchange(&mut session, &"x".repeat(1000), &"y".repeat(1000));
    }
    let script = measured_at(&[120_000; 5]);
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, "work", script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let expected = [
        "ask", "full", "ask", "line", "ask", "copied", "fold", "ask", "full", "ask",
    ];
    assert_eq!(told(&facts), expected);
}

/// A selection other than the last answered one has no cache to keep.
#[test]
fn a_changed_selection_folds_what_waits_and_copies_nothing() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    let script = Script::new().then(Reply::text("ack"));
    let _ = drive(&mut session, &mut since, "first", script);
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    let script = Script::new().then(Reply::text("ack"));
    let _ = drive(&mut session, &mut since, "same model", script);
    assert!(shown(&session).contains(&"first".to_string()));
    set_provider(
        &mut session,
        scripted("other-model", Script::new().then(Reply::text("ack"))),
    );
    let outcome = deliberate(&mut session, "another");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert!(shown(&session)[0].contains("in your own words"));
    assert_eq!(lists(&records(&session)), [Author::Agent]);
}

/// One gist over a hundred turns is taken past the forced threshold, with copied gists
/// under it that open level by level.
#[test]
fn one_gist_over_everything_is_enough_past_the_forced_threshold() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    for _ in 0..50 {
        close_exchange(&mut session, "ask", "answer");
    }
    let call = "exarch-context `gist $[[[from: 1, to: 100, text: 'everything']]]";
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("c0", call)]).input(120_000))
        .then(Reply::text("done"));
    let Drive { facts, .. } = drive(&mut session, &mut since, "shorten", script);
    let answered = facts.iter().any(|record| {
        matches!(record, Record::Transcript(Transcript::ToolResult(result))
            if result.content.contains("1 gist taken")
                && result.content.contains("copied gists under your list: 5, over turns 1–100"))
    });
    assert!(answered, "{facts:?}");
    assert_eq!(lists(&facts), [Author::Agent]);

    let context = session.body.log.context();
    let mut open = vec![crate::record::Span::new(1, 100).unwrap()];
    let mut turns = 0;
    while let Some(of) = open.pop() {
        let under = context.opened(of, |bytes| bytes as u64).expect("a gist");
        assert!((1..=20).contains(&under.len()), "{of}: {}", under.len());
        for entry in under {
            if entry.span.is_single() {
                turns += 1;
            } else {
                open.push(entry.span);
            }
        }
    }
    assert_eq!(turns, 100);
}

/// An overflow with a gist waiting that suffices folds it and copies nothing.
#[test]
fn an_overflow_folds_what_waits_before_it_copies() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    close_exchange(&mut session, &"x".repeat(4000), "read");
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    // Too much behind the gist for it to halve what stands.
    close_exchange(&mut session, &"y".repeat(40_000), "read");
    let script = Script::new()
        .then(Reply::error(overflow(250_000)))
        .then(Reply::text("done"));
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, "go", script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(told(&facts), ["gists", "ask", "fold", "ask"]);
}

/// With one gist and the turn in hand there is nothing left to copy: the
/// refusal is told, and no request is made twice.
#[test]
fn an_overflow_with_nothing_to_copy_is_told() {
    let mut session = chat_trunk();
    let mut since = here(&session.fleet.exarchate);
    close_exchange(&mut session, "old", "answer");
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    session.body.log.fold(0, None).unwrap();
    let script = Script::new().then(Reply::error(overflow(19_000)));
    let prompt = "x".repeat(100_000);
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, &prompt, script);
    assert!(
        matches!(
            outcome,
            Err(Fault::Provider(ProviderError::Overflow { .. }))
        ),
        "{outcome:?}"
    );
    assert_eq!(told(&facts), ["gists", "fold", "ask"]);
}

/// Lines over a short prompt would weigh more than it does, so an overflow by
/// one huge turn is told, and nothing is folded or asked again.
#[test]
fn an_overflow_that_no_copy_relieves_changes_nothing() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    let huge = format!("return 1 # {}", "y".repeat(200_000));
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("c", &huge)]))
        .then(Reply::error(overflow(128_000)));
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, "short", script);
    assert!(
        matches!(
            outcome,
            Err(Fault::Provider(ProviderError::Overflow { .. }))
        ),
        "{outcome:?}"
    );
    assert_eq!(told(&facts), ["ask", "ask"]);
    assert_eq!(shown(&session)[0], "short");
}

/// The retry goes out as it was weighed, though what is left is past the forced threshold
/// of the window just learnt.
#[test]
fn a_retry_is_smaller_and_says_nothing_new() {
    let mut session = Agent::for_test("system").unwrap();
    let mut since = here(&session.fleet.exarchate);
    for _ in 0..3 {
        close_exchange(&mut session, &"x".repeat(10_000), &"y".repeat(10_000));
    }
    let prompt = "z".repeat(140_000);
    let script = Script::new()
        .then(Reply::error(overflow(40_000)))
        .then(Reply::text("done"));
    let Drive { outcome, facts, .. } = drive(&mut session, &mut since, &prompt, script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(told(&facts), ["ask", "copied", "fold", "ask"]);
    assert!(
        session
            .body
            .reading(&session.reader(), Some(40_000))
            .past_forced_threshold()
    );
}

/// A fold leaves a Claude's old thoughts behind, which is enough by itself;
/// another maker's go only with their turns.
#[test]
fn an_overflow_by_old_thoughts_is_relieved() {
    for (model, relief) in [
        ("claude-opus-5-6", &["fold"][..]),
        ("test-model", &["copied", "fold"]),
    ] {
        let mut session = chat_trunk();
        let script = Script::new()
            .then(Reply::error(overflow(190_000)))
            .then(Reply::text("done"));
        set_provider(&mut session, scripted(model, script));
        let tools = session.reader().label.tools;
        let reply_author = crate::provider::ReplyAuthor {
            signer: "key".into(),
            model: model.into(),
            tools,
            sendable: None,
        };
        let thought = ChatMessage::assistant(vec![
            ContentPart::ThoughtSignature("signed".into()),
            ContentPart::ReasoningContent("x".repeat(100_000)),
            ContentPart::Text("so".into()),
        ]);
        let log = &mut session.body.log;
        log.append_user("think".into(), Voice::Human).unwrap();
        log.append_assistant(thought, None, Some(reply_author))
            .unwrap();
        let before = session.body.log.context().bytes_now(&session.reader());
        let outcome = deliberate(&mut session, "go");
        assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
        let expected = [&["ask"], relief, &["ask"]].concat();
        assert_eq!(told(&records(&session)), expected, "{model}");
        let after = session.body.log.context().bytes_now(&session.reader());
        assert!(before > 100_000 && after < 2_000, "{model}: {after}");
    }
}

#[test]
fn non_shell_answers_add_no_syncs_to_the_two_scripted_attempts() {
    use serde_json::json;
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.tools = crate::provider::Toolset::offered(true);
    let mut session = Agent::for_test_with(launch).unwrap();
    let mut since = here(&session.fleet.exarchate);
    let calls = [
        ("ral", json!(false)),
        ("thinking", json!({"thought": "relay this"})),
        ("thinking", json!({})),
        ("missing", json!({})),
    ];
    let calls = calls.into_iter().zip(["a", "b", "c", "d"]);
    let calls = calls.map(|((name, input), id)| ToolCall {
        call_id: id.into(),
        fn_name: name.into(),
        fn_arguments: input,
        thought_signatures: None,
    });
    let script = Script::new()
        .then(Reply::tool_calls(calls.collect()))
        .then(Reply::text("done"));
    let before = session.emitter().sync_count();
    session.fleet.exarchate.listen();
    let Drive { outcome, facts } = drive(&mut session, &mut since, "answer without shell", script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        session.emitter().sync_count() - before,
        2,
        "one per request"
    );
    let id = session.id();
    let evaluating = |line: &LineUpdate| matches!(&line.agents[&id].vitals, Some(vitals) if vitals.state == AgentState::Evaluating);
    let said = session.fleet.exarchate.said();
    assert!(!said.is_empty() && !said.iter().any(evaluating));
    assert_eq!(dispatched(&facts), [] as [&str; 0]);
    let answers: Vec<_> = facts
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::ToolResult(r)) => Some((r.id.as_str(), &*r.content)),
            _ => None,
        })
        .collect();
    let says = [
        ("a", "tool input is not a JSON object"),
        ("b", "relayed"),
        ("c", "missing required string field `thought`"),
        ("d", "unknown tool `missing`"),
    ];
    assert_eq!(answers.len(), says.len(), "{answers:?}");
    for (answer, says) in answers.iter().zip(says) {
        assert!(
            answer.0 == says.0 && answer.1.contains(says.1),
            "{answer:?}"
        );
    }
}

/// The newest reply's record says how old the cache is.
#[test]
fn a_waiting_gist_folds_once_the_cache_has_outlived_the_last_reply() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "one", "two");
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    let answered = session.body.log.context().answered_at().unwrap();
    let life = crate::agent::gauge::judge::UNSAID_LIFE;
    let later = answered + u64::try_from(life.as_millis()).unwrap();
    for (now, lost) in [(answered, false), (later, false), (later + 1, true)] {
        assert_eq!(session.body.cache_lost(true, now), lost, "{now}");
    }
}
