//! End-to-end tests for [`crate::agent::Agent::deliberate`] driven through
//! a scripted provider backend (`crate::provider::Provider::scripted`).
//! This is the composition the protocol machine (`event.rs`) is exercised
//! on an agent's own thread: `deliberate` renders the transcript, calls the
//! provider, commits the reply, runs the tool batch, drains tool-boundary
//! steering, and continues until it reaches quiescence — the path
//! `event.rs`'s unit tests never see.
//!
//! The a-committed-message-is-admissible-to-every-provider invariant (every committed message
//! serialises to a request every provider accepts) is asserted by
//! round-tripping the committed messages through the same genai
//! `ChatMessage` serialisation the live request uses.

use crate::agent::outcome::{Fault, Outcome};
use crate::agent::testkit::{observe, set_provider};
use crate::agent::{Agent, Prompt};
use crate::bus::{BusReceiver, Signal};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{CutShort, Provider, ProviderError};
use crate::record::AgentState;
use crate::record::Recorded;
use crate::record::{Display, Forensic, Record, Transcript, Transient};
use crate::record::{EditAuthority, Eviction};
use genai::chat::{ChatRole, ContentPart, ToolCall};
use ral_core::process::SessionScope;
use std::sync::Arc;

/// The provider snapshot one exchange reads before deliberating.
fn scripted(model: &str, script: Script) -> Arc<Provider> {
    Arc::new(Provider::scripted(model, script))
}

/// The drained result of one `deliberate` run: the outcome, every durable
/// fact recorded, and every transient the worker emitted.
struct Drive {
    outcome: Result<Outcome, Fault>,
    facts: Vec<Record>,
    transients: Vec<Transient>,
}

/// Run one exchange and drain its facts and transients.
fn drive_deliberate(session: &mut Agent, rx: &BusReceiver, prompt: &str) -> Drive {
    let id = session.id();
    let outcome = session.deliberate_with_prompt(
        &SessionScope::default().child(),
        Prompt::human(prompt.to_string()),
    );
    let mut facts = Vec::new();
    let mut transients = Vec::new();
    for signal in rx.drain_pending() {
        match signal {
            Signal::Commit(agent, commit) if agent == id => {
                facts.extend(commit.into_records().into_iter().map(Recorded::into_value));
            }
            Signal::Transient(agent, transient) if agent == id => transients.push(transient),
            _ => {}
        }
    }
    Drive {
        outcome,
        facts,
        transients,
    }
}

/// A `ral` tool call invoking `cmd`.
fn ral_call(id: &str, cmd: &str) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        fn_name: "ral".into(),
        fn_arguments: serde_json::json!({
            "command": cmd,
            "description": "test command",
        }),
        thought_signatures: None,
    }
}

/// Assert every committed model-view message serialises (the proxy for
/// "every provider accepts the request") and that no assistant message
/// is empty.
fn assert_admissible(session: &Agent) {
    for m in session.rendered_messages() {
        let json = serde_json::to_string(&m).expect("committed message must serialise");
        if m.role == ChatRole::Assistant {
            assert!(
                !m.content.is_empty(),
                "committed assistant message is empty (rejected by strict backends): {json}"
            );
        }
    }
}

/// A turn's reasoning commits ahead of *every* paragraph of the answer it
/// deliberated into, not merely ahead of the tail.  The chopper commits
/// prose paragraph by paragraph, so a `∴` authored at the turn's end lands
/// between the paragraphs already committed and the tail not yet — which is
/// what the reader sees as thinking arriving mid-answer.
#[test]
fn reasoning_commits_ahead_of_every_paragraph_of_the_answer() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new().then(
            Reply::text("First paragraph.\n\nSecond paragraph.").thinking("weighing the cases"),
        ),
    );
    set_provider(&mut session, provider);

    let feed = observe(&session);
    let Drive { facts, .. } = drive_deliberate(&mut session, feed.rx(), "hi");
    let kinds: Vec<&Display> = facts
        .iter()
        .filter_map(|record| match record {
            Record::Display(d) => Some(d),
            Record::Transcript(_) | Record::Control(_) | Record::Forensic(_) => None,
        })
        .collect();
    let thinking = kinds
        .iter()
        .position(|d| matches!(d, Display::Thinking { .. }))
        .unwrap_or_else(|| panic!("the turn's reasoning never committed: {kinds:?}"));
    let answers: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, d)| matches!(d, Display::Answer { .. }))
        .map(|(i, _)| i)
        .collect();
    assert!(
        answers.len() >= 2,
        "the answer must chop into more than one commit for this to discriminate: {kinds:?}"
    );
    assert!(
        thinking < answers[0],
        "reasoning commits ahead of the whole answer, not between its paragraphs: {kinds:?}"
    );
}

/// A `let` binding committed by an earlier tool call survives into the
/// next tool call — the persistent-shell contract `deliberate` relies on.
#[test]
fn bindings_persist_across_tool_calls() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call("c1", "let xv = 41")]))
            .then(Reply::tool_calls(vec![ral_call("c2", "echo $[$xv + 1]")]))
            .then(Reply::text("done")),
    );
    set_provider(&mut session, provider);

    let feed = observe(&session);
    let Drive { outcome, .. } = drive_deliberate(&mut session, feed.rx(), "compute");
    assert!(matches!(outcome, Ok(Outcome::Complete)));

    // The second tool result must show 42 — the binding survived.
    let results: Vec<_> = session
        .rendered_messages()
        .into_iter()
        .filter(|m| m.role == ChatRole::Tool)
        .collect();
    let joined: String = results
        .iter()
        .flat_map(|m| {
            m.content.iter().filter_map(|p| match p {
                ContentPart::ToolResponse(r) => Some(r.content.clone()),
                _ => None,
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("42"),
        "expected 42 in tool results, got: {joined}"
    );
}

/// A `MaxTokens` reply carrying captured tool calls must run them
/// and continue, not return `Truncated` while the session is
/// `AwaitingToolResults` (which strands the protocol and fails the next
/// `append_user`).  The truncated-with-tools reply runs the tool; the next
/// reply reaches quiescence.
#[test]
fn truncated_with_tool_calls_runs_and_continues() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::truncated_with_tool_calls(vec![ral_call(
                "c1",
                "let truncated_marker = 1",
            )]))
            .then(Reply::text("resumed after truncation")),
    );
    set_provider(&mut session, provider);

    let feed = observe(&session);
    let Drive { outcome, facts, .. } =
        drive_deliberate(&mut session, feed.rx(), "do work then get cut off");
    match outcome {
        Ok(Outcome::Complete) => {}
        other => panic!("truncated-with-tools must run and complete, got {other:?}"),
    }
    assert!(
        facts
            .iter()
            .any(|f| matches!(f, Record::Display(Display::ToolCall { tool, .. }) if tool == "ral")),
        "the captured tool call must be run, not dropped"
    );
    assert!(session.is_ready());
    assert_admissible(&session);
}

/// A stream that stalls after some text has streamed must not discard the
/// work and end the run: `deliberate` commits the streamed prefix as the
/// assistant message and returns `Truncated` carrying the stall cause, so the
/// nudge continues the exchange with `continue`.  Salvaging the prefix does
/// not soften the failure — the classified cause reaches the user whole, under
/// the error chrome — but the fact is recorded exactly once, and it is
/// `stall_cause` that tells every renderer the exchange survived it.
#[test]
fn stalled_stream_commits_partial_and_truncates() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new().then(Reply::stalled("partial answer before the stall")),
    );
    set_provider(&mut session, provider);

    let feed = observe(&session);
    let Drive { outcome, facts, .. } =
        drive_deliberate(&mut session, feed.rx(), "answer at length");
    match &outcome {
        Err(Fault::Provider(ProviderError::Truncated { cause })) => match cause.as_ref() {
            CutShort::Stalled(cause) => assert_eq!(
                cause.summary(),
                "connection failed: service \"scripted\" could not complete the chat request: timed out waiting for stream data"
            ),
            other @ CutShort::OutputCap { .. } => {
                panic!("a stall must carry its own cut, got {other:?}")
            }
        },
        other => panic!("a committed stall must surface as Truncated, got {other:?}"),
    }
    // The streamed prefix is committed verbatim, so the exchange the nudge
    // continues resumes from exactly what the user already saw.
    let committed: Vec<_> = session
        .rendered_messages()
        .into_iter()
        .filter(|m| m.role == ChatRole::Assistant)
        .filter_map(|m| m.content.first_text().map(str::to_string))
        .collect();
    assert!(
        committed
            .iter()
            .any(|t| t == "partial answer before the stall"),
        "the streamed prefix must be committed, got {committed:?}",
    );
    // One fact, one record: the returned cut is the whole report of it, and
    // the caller's `Forensic::ProviderError` the one record of it —
    // so `deliberate` leaves no forensic of its own beside it.
    assert!(
        !facts.iter().any(|f| matches!(
            f,
            Record::Forensic(Forensic::ProviderError { .. } | Forensic::Error { .. })
        )),
        "a cut `deliberate` returns must not also be recorded by it, \
         got {facts:?}",
    );
    // And what that record grades below a failure ending the exchange is
    // `stall_cause`, carrying the provider's own words whole and at error
    // weight: a ` | `-joined slate note beside a model switch reads as
    // housekeeping, and a stall is a dropped connection the user must act on.
    let Err(Fault::Provider(error)) = &outcome else {
        unreachable!("asserted Truncated above")
    };
    assert!(
        matches!(
            error.stall_cause(),
            Some(ProviderError::Transient { cause, .. })
                if matches!(cause, crate::failure::RetryableProviderCause::Service(failure) if failure.cause.as_ref() == &crate::failure::ServiceCause::StreamTimeout(crate::failure::StreamTimeoutKind::Read))
        ),
        "the stall cause must reach the renderers through stall_cause, \
         got {error:?}",
    );
    assert!(session.is_ready());
    assert_admissible(&session);
}

/// An empty assistant reply (zero content parts) must never be
/// committed empty — a stub is substituted so the transcript stays
/// admissible — while the outcome still surfaces as `Empty` for the nudge.
#[test]
fn empty_reply_commits_a_stub_not_empty_content() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted("test-model", Script::new().then(Reply::empty()));
    set_provider(&mut session, provider);

    let feed = observe(&session);
    let Drive { outcome, .. } = drive_deliberate(&mut session, feed.rx(), "say nothing");
    assert!(
        matches!(outcome, Ok(Outcome::Empty)),
        "an empty reply still surfaces as Empty for the nudge"
    );
    // The committed assistant message must not be empty — this is the
    // invariant `assert_admissible` enforces.
    assert_admissible(&session);
    let assistants: Vec<_> = session
        .rendered_messages()
        .into_iter()
        .filter(|m| m.role == ChatRole::Assistant)
        .collect();
    assert!(
        !assistants.is_empty() && assistants.iter().all(|m| !m.content.is_empty()),
        "the empty reply must have been replaced with a non-empty stub"
    );
}

/// A forced eviction is weighed at every turn boundary, before the request is
/// taken, and rewrites the context to the head eviction plus the recent
/// exchange, verbatim, with no provider round-trip of its own.  `test-model`
/// has no pricing-catalog entry, so the context window is unknown and the
/// byte fallback (`gauge::EVICT_THRESHOLD`, 500 KiB) is the live trigger:
/// the older exchange is the larger, so half the history holds the newer one
/// whole.
#[test]
fn eviction_fires_at_the_turn_boundary_and_keeps_the_recent_exchange() {
    let mut session = Agent::for_test("system").unwrap();
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::text("ack one"))
            .then(Reply::text("ack two"))
            .then(Reply::text("done")),
    );
    set_provider(&mut session, provider);

    let first = format!("EXCHANGE1 {}", "x".repeat(450_000));
    let second = format!("EXCHANGE2 {}", "y".repeat(150_000));
    let feed = observe(&session);
    let Drive { outcome: acked, .. } = drive_deliberate(&mut session, feed.rx(), &first);
    assert!(matches!(acked, Ok(Outcome::Complete)));
    // The second prompt tips the history over the threshold, so its own
    // first turn boundary sheds the first exchange — the prompt in hand
    // being the one turn no cut may take.
    let Drive {
        outcome: acked,
        transients,
        ..
    } = drive_deliberate(&mut session, feed.rx(), &second);
    assert!(matches!(acked, Ok(Outcome::Complete)));
    assert!(
        transients
            .iter()
            .any(|t| matches!(t, Transient::State(AgentState::Evicting))),
        "the eviction must announce its own state"
    );
    let Drive { outcome, .. } = drive_deliberate(&mut session, feed.rx(), "after");
    match outcome {
        Ok(Outcome::Complete) => {}
        other => panic!("expected Complete, got {other:?}"),
    }
    // Three scripted replies for three deliberations: a request of the
    // eviction's own would have drained the queue and panicked the scripted
    // provider before this line.
    let view = session.rendered_messages();
    assert_eq!(view[0].role, ChatRole::User);
    let eviction = view[0].content.first_text().unwrap_or_default();
    assert!(
        eviction.starts_with("[EXARCH // Turn") && eviction.contains("left your context"),
        "the context must open on the forced eviction's note, got {eviction:?}"
    );
    assert!(
        eviction.contains("in a forced eviction, without a note"),
        "the eviction says it was a forced eviction, got {eviction:?}"
    );
    let rendered = serde_json::to_string(&view).unwrap();
    assert!(
        !rendered.contains(&"x".repeat(1000)),
        "the evicted prefix's body must leave the context"
    );
    assert!(
        rendered.contains("EXCHANGE2") && rendered.contains("ack two"),
        "the recent exchange is kept verbatim"
    );
    assert!(session.is_ready());

    // Reclamation is heap-only: the one seam's log keeps every byte.
    #[derive(serde::Deserialize)]
    struct Line {
        commit: Commit,
    }
    #[derive(serde::Deserialize)]
    struct Commit {
        records: Vec<Record>,
    }
    let records: Vec<Record> = serde_json::Deserializer::from_reader(std::io::BufReader::new(
        std::fs::File::open(session.log_dir().path().join("record.jsonl")).unwrap(),
    ))
    .into_iter::<Line>()
    .map(|line| line.map(|line| line.commit.records))
    .collect::<Result<Vec<_>, _>>()
    .unwrap()
    .concat();
    assert!(
        records.iter().any(|record| matches!(
            record,
            Record::Transcript(Transcript::UserPrompt { text, .. }) if text.contains("EXCHANGE1")
        )),
        "an eviction must not touch the durable record log"
    );
    assert!(
        records.iter().any(|record| matches!(
            record,
            Record::Transcript(Transcript::Evicted(Eviction {
                note: None,
                by: EditAuthority::Harness,
                ..
            }))
        )),
        "a forced eviction must record a harness-authored context edit, and write no note"
    );
}

#[test]
fn non_shell_answers_add_no_syncs_to_the_two_scripted_attempts() {
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.tools = crate::provider::Toolset::offered(true);
    let mut session = Agent::for_test_with(launch).unwrap();
    let call = |id: &str, name: &str, input| ToolCall {
        call_id: id.into(),
        fn_name: name.into(),
        fn_arguments: input,
        thought_signatures: None,
    };
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![
                    call("bad-ral", "ral", serde_json::json!(false)),
                    call(
                        "thought",
                        "thinking",
                        serde_json::json!({"thought": "relay this"}),
                    ),
                    call("bad-thought", "thinking", serde_json::json!({})),
                    call("unknown", "missing", serde_json::json!({})),
                ]))
                .then(Reply::text("done")),
        ),
    );

    let before = session.seam().sync_count();
    let feed = observe(&session);
    let Drive {
        outcome,
        facts,
        transients,
    } = drive_deliberate(&mut session, feed.rx(), "answer without shell");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(
        session.seam().sync_count() - before,
        2,
        "one S1 per attempt, no S2"
    );
    assert!(
        !transients
            .iter()
            .any(|event| matches!(event, Transient::State(AgentState::Evaluating)))
    );
    assert!(!facts.iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::ToolDispatched { .. })
            | Record::Display(Display::Verdict { .. })
    )));
    let answers: Vec<_> = facts
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result),
            _ => None,
        })
        .collect();
    let [bad_ral, thought, bad_thought, unknown] = answers.as_slice() else {
        panic!("four local answers, got {answers:?}");
    };
    assert_eq!(
        answers
            .iter()
            .map(|answer| answer.id.as_str())
            .collect::<Vec<_>>(),
        ["bad-ral", "thought", "bad-thought", "unknown"]
    );
    assert!(bad_ral.content.contains("tool input is not a JSON object"));
    assert_eq!(thought.content, "relayed");
    assert!(
        bad_thought
            .content
            .contains("missing required string field `thought`")
    );
    assert_eq!(unknown.content, "unknown tool `missing`");
}
