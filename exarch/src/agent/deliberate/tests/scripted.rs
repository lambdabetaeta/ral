//! Whole deliberations against a scripted provider, by what they commit.

use super::*;
use crate::provider::CutShort;
use crate::record::{AgentState, Author, Recorded};
use genai::chat::ChatRole;

struct Drive {
    outcome: Result<Outcome, Fault>,
    facts: Vec<Record>,
    transients: Vec<Transient>,
}

/// Run one exchange against `script`, and drain what it published.
fn drive(session: &mut Agent, feed: &crate::bus::FleetBus, prompt: &str, script: Script) -> Drive {
    run_script(session, script);
    let outcome = deliberate(session, prompt);
    let (mut facts, mut transients) = (Vec::new(), Vec::new());
    for signal in feed.rx().drain_pending() {
        match signal {
            Signal::Commit(commits) => facts.extend(
                commits
                    .into_iter()
                    .flat_map(Commit::into_records)
                    .map(Recorded::into_value),
            ),
            Signal::Transient(_, transient) => transients.push(transient),
            Signal::Born(..) => {}
        }
    }
    assert!(session.is_ready());
    assert_admissible(session);
    Drive {
        outcome,
        facts,
        transients,
    }
}

/// A strict backend rejects an empty assistant message.
fn assert_admissible(session: &Agent) {
    for m in session.rendered_messages() {
        let json = serde_json::to_string(&m).expect("a committed message serialises");
        assert!(
            m.role != ChatRole::Assistant || !m.content.is_empty(),
            "{json}"
        );
    }
}

/// Prose commits paragraph by paragraph, so reasoning authored at the turn's
/// end would land in the middle of the answer.
#[test]
fn reasoning_commits_ahead_of_every_paragraph_of_the_answer() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let reply = Reply::text("First paragraph.\n\nSecond paragraph.").thinking("weighing");
    let Drive { facts, .. } = drive(&mut session, &feed, "hi", Script::new().then(reply));
    let mut said = facts.iter().filter(|record| {
        matches!(
            record,
            Record::Display(Display::Thinking { .. } | Display::Answer { .. })
        )
    });
    assert!(matches!(
        said.next(),
        Some(Record::Display(Display::Thinking { .. }))
    ));
    assert!(said.clone().count() >= 2);
    assert!(said.all(|record| matches!(record, Record::Display(Display::Answer { .. }))));
}

/// A cut reply which carried calls runs them: returning would leave the
/// session waiting for their results.
#[test]
fn truncated_with_tool_calls_runs_and_continues() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let script = Script::new()
        .then(Reply::truncated_with_tool_calls(vec![ral_call("c1", "1")]))
        .then(Reply::text("resumed after truncation"));
    let Drive { outcome, facts, .. } = drive(&mut session, &feed, "get cut off", script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(dispatched(&facts), ["c1"]);
}

/// A stall keeps the text already streamed and is told once, whole, by the
/// caller: `deliberate` leaves no forensic of its own beside the cut.
#[test]
fn stalled_stream_commits_partial_and_truncates() {
    const PARTIAL: &str = "partial answer before the stall";
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let script = Script::new().then(Reply::stalled(PARTIAL));
    let Drive { outcome, facts, .. } = drive(&mut session, &feed, "answer at length", script);
    let Err(Fault::Provider(error)) = &outcome else {
        panic!("a committed stall is a cut, got {outcome:?}");
    };
    assert!(
        matches!(error, ProviderError::Truncated { cause } if matches!(&**cause, CutShort::Stalled(cause)
        if cause.summary() == "connection failed: the stream stalled"))
    );
    assert!(matches!(
        error.stall_cause(),
        Some(ProviderError::Transient { .. })
    ));
    assert_eq!(shown(&session), ["answer at length", PARTIAL]);
    assert!(!facts.iter().any(|fact| matches!(
        fact,
        Record::Forensic(Forensic::ProviderError { .. } | Forensic::Error { .. })
    )));
}

#[test]
fn empty_reply_commits_a_stub_not_empty_content() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let script = Script::new().then(Reply::empty());
    let Drive { outcome, .. } = drive(&mut session, &feed, "say nothing", script);
    assert!(matches!(outcome, Ok(Outcome::Empty)), "{outcome:?}");
    assert_eq!(shown(&session), ["say nothing", EMPTY_ASSISTANT_STUB]);
}

/// `test-model` has no known window, so the byte threshold is the trigger. The
/// fold is made before the request, without one of its own, and leaves the log
/// whole. With no gist waiting, lines are copied over the oldest turns, and a
/// gist over them takes their place at the next fold.
#[test]
fn copied_lines_stand_for_the_oldest_turns_until_a_gist_does() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let (first, second) = bulky();
    for prompt in [&first, &second] {
        let script = Script::new().then(Reply::text("ack"));
        let Drive { outcome, .. } = drive(&mut session, &feed, prompt, script);
        assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    }
    let sent = shown(&session);
    let [copied, .., kept, ack] = sent.as_slice() else {
        panic!("copied lines and the recent exchange: {}", sent.len());
    };
    assert!(!sent.contains(&first));
    assert!(
        copied.starts_with("[EXARCH // Turn 1, in lines copied by exarch"),
        "{copied:.400}"
    );
    assert_eq!((kept, ack.as_str()), (&second, "ack"));
    let log = records(&session);
    assert!(log.iter().any(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { text, .. }) if *text == first)));
    assert_eq!(lists(&log), [Author::Copied]);

    session.body.log.gist(&[(1, 1, "my own words")]).unwrap();
    assert_eq!(&shown(&session)[0], copied, "a gist waits");
    session.body.log.fold(None).unwrap();
    let now = &shown(&session)[0];
    assert!(now.contains("in your own words") && now.contains("my own words"));
}

#[test]
fn at_the_threshold_a_waiting_gist_folds_and_nothing_is_copied() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let (first, second) = bulky();
    let script = Script::new().then(Reply::text("ack"));
    let _ = drive(&mut session, &feed, &first, script);
    session.body.log.gist(&[(1, 2, "mine")]).unwrap();
    let script = Script::new().then(Reply::text("ack"));
    let Drive { outcome, facts, .. } = drive(&mut session, &feed, &second, script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    let folds = |record: &&Record| matches!(record, Record::Transcript(Transcript::Folded));
    assert_eq!(facts.iter().filter(folds).count(), 1);
    assert_eq!(lists(&facts), [Author::Agent]);
    assert!(shown(&session)[0].contains("in your own words"));
}

/// Two prompts, the second of which tips the history past the threshold.
fn bulky() -> (String, String) {
    (
        format!("EXCHANGE1 {}", "x".repeat(450_000)),
        format!("EXCHANGE2 {}", "y".repeat(150_000)),
    )
}

/// Whose each recorded list of gists is.
fn lists(records: &[Record]) -> Vec<Author> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::Gisted { by, .. }) => Some(*by),
            _ => None,
        })
        .collect()
}

#[test]
fn non_shell_answers_add_no_syncs_to_the_two_scripted_attempts() {
    use serde_json::json;
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.tools = crate::provider::Toolset::offered(true);
    let mut session = Agent::for_test_with(launch).unwrap();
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
    let before = session.seam().sync_count();
    let feed = observe(&session);
    let Drive {
        outcome,
        facts,
        transients,
    } = drive(&mut session, &feed, "answer without shell", script);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(session.seam().sync_count() - before, 2, "one per request");
    let evaluating = |t: &Transient| matches!(t, Transient::State(AgentState::Evaluating));
    assert!(!transients.iter().any(evaluating));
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
