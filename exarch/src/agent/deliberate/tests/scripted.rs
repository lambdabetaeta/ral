//! Whole deliberations against a scripted provider, by what they commit.

use super::*;
use crate::provider::CutShort;
use crate::record::{AgentState, Eviction, Recorded};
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
        if cause.summary() == "connection failed: service \"scripted\" could not complete the chat request: timed out waiting for stream data"))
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
/// cut is taken before the request, without one of its own, and leaves the
/// log whole.
#[test]
fn eviction_fires_at_the_turn_boundary_and_keeps_the_recent_exchange() {
    let mut session = Agent::for_test("system").unwrap();
    let feed = observe(&session);
    let first = format!("EXCHANGE1 {}", "x".repeat(450_000));
    let second = format!("EXCHANGE2 {}", "y".repeat(150_000));
    let evicts = [(&first, false), (&second, true)].map(|(prompt, evicts)| {
        let script = Script::new().then(Reply::text("ack"));
        let Drive {
            outcome,
            transients,
            ..
        } = drive(&mut session, &feed, prompt, script);
        assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
        let announced = |t: &Transient| matches!(t, Transient::State(AgentState::Evicting));
        transients.iter().any(announced) == evicts
    });
    assert_eq!(evicts, [true; 2], "only the prompt that tips the history");
    let shown = shown(&session);
    let [note, .., kept, ack] = shown.as_slice() else {
        panic!("a note and the recent exchange: {}", shown.len());
    };
    assert!(!shown.contains(&first));
    assert!(
        note.starts_with("[EXARCH // Turn")
            && note.contains("left your context")
            && note.contains("in a forced eviction, without a note"),
        "{note:.400}"
    );
    assert_eq!((kept, ack.as_str()), (&second, "ack"));
    let records = records(&session);
    assert!(records.iter().any(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { text, .. }) if *text == first)));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::Evicted(Eviction {
            note: None,
            by: EditAuthority::Harness,
            ..
        }))
    )));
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
