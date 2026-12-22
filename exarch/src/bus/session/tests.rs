use super::*;
use crate::bus::seam::rows_of;
use crate::bus::{FleetBus, Run, commits};
use crate::failure::{ContextFailure, RecordReadFailure};
use crate::provider::Tuning;
use crate::record::context::{ItemKind, Location};
use crate::record::inflight::UNRUN_TOOL_CALL;
use crate::record::{
    Birth, BirthKind, BlockId, Cause, Control, ControlState, Decision, Display, EditAuthority,
    Forensic, Life, Lineage, LocalControl, LocalPost, LocalSender, Post, PostId, QuiesceReason,
    Record, Recorded, Role, ScheduleOrigin, SeedKind, Selected, Sender, Spent, Status, ToolResult,
    Transcript, TranscriptPart, TranscriptTurn, TurnKind, Verb, Verdict, Voice, commit_line,
    recover::{Outcome, ResumeOptions, ValidatedTree, admit, plan, scan},
};
use genai::chat::{ContentPart, ToolCall};
use ral_core::own::TestDir;
use ral_core::process::SessionScope;
use regex::Regex;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixture_dir(tag: &str) -> TestDir {
    OwnDir::for_test(&format!("record-{tag}")).expect("run directory")
}

fn scanned(dir: &OwnDir) -> ValidatedTree {
    scan(dir.open_update(RECORD).unwrap(), dir).unwrap()
}

fn read_context(log: &AgentLog) -> Context {
    scanned(log.context().run_dir())
        .agents
        .remove(&log.id())
        .unwrap()
        .context
        .unwrap()
}

fn founding(dir: &OwnDir, system: &str, grants: RecordedGrants) -> AgentLog {
    let scope = SessionScope::default();
    let started = Started {
        name: "main".into(),
        selected: Selected::for_test("model"),
        grants,
    };
    let (run, birth) = Run::found(
        dir,
        &scope,
        FleetBus::session().0,
        Decision::Found {
            started: started.clone(),
            resumable: true,
            system: system.into(),
        },
    )
    .unwrap();
    AgentLog::born(run.emitter(birth.agent()), dir, &started, &birth, None)
}

fn options(seed: Option<(SeedKind, String)>) -> ResumeOptions {
    ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        seed,
        resume_on_reset: true,
    }
}

/// Preflight's answer when every open agent reopens as recorded, a recurring
/// booking moving one past the resume time.
fn ready(tree: &ValidatedTree, options: &ResumeOptions) -> BTreeMap<AgentId, Outcome> {
    tree.forest
        .iter()
        .filter(|(_, node)| node.is_open())
        .map(|(id, _)| {
            let agent = &tree.agents[&id];
            let due = agent
                .control
                .schedules()
                .iter()
                .filter(|(_, schedule)| {
                    schedule.next_unix_ms <= options.now
                        && (schedule.origin != ScheduleOrigin::ProviderReset
                            || options.resume_on_reset)
                })
                .map(|(label, schedule)| {
                    let next = schedule.cron.as_ref().map(|_| options.now + 1);
                    (label.to_owned(), next)
                })
                .collect();
            let outcome = Outcome::Ready {
                selected: Box::new(agent.control.model().selected().clone()),
                system: agent.context.as_ref().unwrap().system().to_string(),
                due,
            };
            (id, outcome)
        })
        .collect()
}

/// A committed recovery: the run, its open agents' transcripts and the seeds.
type Recovery = (Arc<Run>, BTreeMap<AgentId, Context>, Vec<(AgentId, PostId)>);

/// Resume the run in `dir`, `adjust` having its say on what preflight found.
fn recover_with(
    dir: &OwnDir,
    options: &ResumeOptions,
    adjust: impl FnOnce(&mut BTreeMap<AgentId, Outcome>),
) -> Recovery {
    let mut tree = scanned(dir);
    let admitted = admit(&mut tree, options, |_, _| Ok(())).unwrap();
    let mut outcomes = ready(&tree, options);
    adjust(&mut outcomes);
    let recovery = plan(tree, admitted, options, &outcomes).unwrap();
    let seeds = recovery.seeds().to_vec();
    let recovered = recovery.commit(dir).unwrap();
    let run = Run::new(
        recovered.log,
        &SessionScope::default(),
        FleetBus::session().0,
    );
    (run, recovered.contexts, seeds)
}

fn recover(dir: &OwnDir, options: &ResumeOptions) -> Recovery {
    recover_with(dir, options, |_| {})
}

fn recover_root(log: &AgentLog) -> AgentLog {
    let dir = log.context().run_dir();
    let started = scanned(dir).agents[&log.id()].started.clone();
    let (run, mut contexts, _) = recover(dir, &options(None));
    let context = contexts.remove(&log.id()).unwrap();
    AgentLog::recovered(run.emitter(log.id()), &started, context)
}

fn clear_root(log: &mut AgentLog) {
    let id = log.id();
    let run = log.seam().run().clone();
    let posted = run
        .write_rows(
            id,
            rows_of(
                NonEmpty::one(LocalControl::Posted(LocalPost {
                    sender: LocalSender::Command(Verb::Clear),
                    text: "/clear".into(),
                })),
                [],
            ),
            None,
        )
        .unwrap();
    let command = PostId::of(&posted);
    drop(
        run.write_built(
            id,
            Some(log.context_mut()),
            crate::app::now_unix_ms(),
            |pre| pre.clear(id, command),
        )
        .unwrap(),
    );
}

fn fresh_root() -> AgentLog {
    AgentLog::for_test(AgentId::new(0), "model").expect("log")
}

fn tool_call(id: &str) -> ContentPart {
    ContentPart::ToolCall(ToolCall {
        call_id: id.into(),
        fn_name: "ral".into(),
        fn_arguments: serde_json::json!({"command": "pwd"}),
        thought_signatures: None,
    })
}

fn assistant_with_tool(id: &str) -> ChatMessage {
    ChatMessage::assistant(vec![tool_call(id)])
}

fn complete_round(s: &mut AgentLog, user: &str, answer: &str) {
    s.append_user(user.into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(ChatMessage::assistant(answer), None)
        .unwrap();
}

fn complete_tool(log: &mut AgentLog, id: &str, content: &str) {
    log.begin_for_test(id.into(), "pwd".into(), "test call".into())
        .unwrap();
    log.complete_tool_call(
        ToolResult {
            id: id.into(),
            content: content.into(),
        },
        false,
    )
    .unwrap();
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a test pattern is a regex")
}

/// The context's items by span, oldest first: `(n, n)` for turn `n`.
fn survey(context: &Context) -> Vec<(u64, u64)> {
    context
        .context_survey()
        .rows
        .iter()
        .map(|row| (row.span.from(), row.span.to()))
        .collect()
}

fn span(from: u64, to: u64) -> Span {
    Span::new(from, to).expect("a test names a run first turn first")
}

fn under(from: u64, to: u64) -> Location {
    Location::Evicted(span(from, to))
}

fn record_path(log: &AgentLog) -> PathBuf {
    log.context().run_dir().path().join(RECORD)
}

fn records(log: &AgentLog) -> Vec<Record> {
    scanned(log.context().run_dir())
        .snapshot(log.id())
        .unwrap()
        .records()
        .unwrap()
        .map(|row| row.unwrap().into_value())
        .collect()
}

/// Every id-bearing record opens a turn; everything else extends the last.
/// Steering names the turn in hand, so it joins the assistant turn it
/// answers rather than opening one.
#[test]
fn turn_partition_joins_steering_and_opens_one_turn_per_id() {
    let mut s = fresh_root();
    s.seam().emit_or_end(Forensic::Error {
        text: "before the first prompt".into(),
    });
    s.import_note(ChatMessage::user("inherited")).unwrap();
    complete_round(&mut s, "prompt", "answer");
    s.append_user("tool prompt".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut s, "call", "result");
    s.append_steering("steer".into(), Voice::Human, None)
        .unwrap();
    s.append_assistant(ChatMessage::assistant("finished"), None)
        .unwrap();

    assert_eq!(
        s.context()
            .transcript_index()
            .iter()
            .map(|row| (row.span.from(), row.role))
            .collect::<Vec<_>>(),
        vec![
            (1, Role::User),
            (2, Role::User),
            (3, Role::Assistant),
            (4, Role::User),
            (5, Role::Assistant),
            (6, Role::Assistant),
        ]
    );
    assert_eq!(
        s.context().transcript_index()[0].kind,
        ItemKind::Turn(TurnKind::Import)
    );
    assert!(
        !s.context()
            .rendered()
            .iter()
            .any(|message| message.content.first_text() == Some("before the first prompt"))
    );
}

/// One id space, so a prompt's id says nothing about how many came before
/// it — intended.
#[test]
fn ids_mint_monotonically_across_edits() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "one");
    complete_round(&mut s, "two", "two");
    assert_eq!(s.context().current_prompt(), Some(3));
    s.evict(span(3, 4), None, EditAuthority::Model).unwrap();
    complete_round(&mut s, "three", "three");
    assert_eq!(s.context().current_prompt(), Some(5));
    s.evict(span(1, 2), None, EditAuthority::Harness).unwrap();
    complete_round(&mut s, "four", "four");
    assert_eq!(s.context().current_prompt(), Some(7));
    assert_eq!(
        s.context().current_turn(),
        Some(8),
        "the newest turn is the answer"
    );
}

#[test]
fn continues_resolution_requires_the_live_prompt() {
    let mut joins = fresh_root();
    complete_round(&mut joins, "one", "one");
    joins
        .append_user("nudge".into(), Some(1), Voice::Human, None)
        .unwrap();
    assert_eq!(joins.context().current_prompt(), Some(1));
    assert_eq!(
        joins.context().transcript_index().len(),
        2,
        "steering opens no turn"
    );

    let mut rewound = fresh_root();
    complete_round(&mut rewound, "one", "one");
    rewound
        .evict(span(1, 2), None, EditAuthority::Model)
        .unwrap();
    rewound
        .append_user("fresh".into(), Some(1), Voice::Human, None)
        .unwrap();
    assert_eq!(rewound.context().current_prompt(), Some(3));

    let mut intervened = fresh_root();
    complete_round(&mut intervened, "one", "one");
    complete_round(&mut intervened, "two", "two");
    intervened
        .append_user("fresh".into(), Some(1), Voice::Human, None)
        .unwrap();
    assert_eq!(intervened.context().current_prompt(), Some(5));

    let mut moved_past = fresh_root();
    complete_round(&mut moved_past, "one", "one");
    complete_round(&mut moved_past, "two", "two");
    moved_past
        .evict(span(3, 4), None, EditAuthority::Model)
        .unwrap();
    moved_past
        .append_user("fresh".into(), Some(1), Voice::Human, None)
        .unwrap();
    assert_eq!(
        moved_past.context().current_prompt(),
        Some(5),
        "turn 1 is no longer the live prompt, whatever is still in context"
    );
}

/// The three refusals an eviction makes by name.
#[test]
fn evict_refuses_the_unclosed_turn_the_unknown_and_a_run_cutting_an_eviction() {
    let mut live = fresh_root();
    live.append_user("live".into(), None, Voice::Human, None)
        .unwrap();
    let failure = live
        .evict(span(1, 1), None, EditAuthority::Model)
        .unwrap_err();
    let Uncommitted::Refused(cause) = &failure else {
        panic!("context refusal")
    };
    assert_eq!(cause, &ContextFailure::CurrentlyWritten(1u64.into()));
    assert_eq!(failure.to_string(), "turn 1 is being written now");
    assert_eq!(cause.advice(), [] as [String; 0]);

    let mut unknown = fresh_root();
    complete_round(&mut unknown, "one", "one");
    assert_eq!(
        unknown
            .evict(span(7, 7), None, EditAuthority::Model)
            .unwrap_err()
            .to_string(),
        "turn 7 is not recorded: the latest is 2"
    );

    complete_round(&mut unknown, "two", "two");
    unknown
        .evict(span(1, 2), None, EditAuthority::Harness)
        .unwrap();
    let failure = unknown
        .evict(span(1, 1), None, EditAuthority::Model)
        .unwrap_err();
    let Uncommitted::Refused(cause) = &failure else {
        panic!("context refusal")
    };
    assert_eq!(
        cause,
        &ContextFailure::StraddledEviction {
            requested: crate::failure::TurnSpan {
                from: 1u64.into(),
                to: 1u64.into()
            },
            covering: crate::failure::TurnSpan {
                from: 1u64.into(),
                to: 2u64.into()
            }
        }
    );
    assert_eq!(
        failure.to_string(),
        "turn 1 cuts the eviction over turns 1–2; the covered turns stand together under one note"
    );
    assert_eq!(
        cause
            .advice()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        &[
            "for an eviction, name from: 1, to: 2 whole, or leave it",
            "to rewind around this note, use its boundaries: turn 1 or turn 3"
        ]
    );
}

/// One [`TranscriptTurn`] per turn named, in transcript order, each
/// addressed by its own `turn` field rather than by argument order. A
/// turn marker carries no model content, so it contributes no message.
#[test]
fn a_transcript_read_answers_one_element_per_turn() {
    let mut s = fresh_root();
    s.append_user("first prompt".into(), None, Voice::Human, None)
        .unwrap();
    s.seam().emit_or_end(Forensic::TurnStarted {
        turn: s.context().next_id(),
        tuning: Tuning::default(),
        via: None,
    });
    s.append_assistant(ChatMessage::assistant("first answer"), None)
        .unwrap();
    complete_round(&mut s, "second prompt", "second answer");

    let read = s
        .context()
        .read_transcript(&[1, 2])
        .expect("closed turns are readable");
    let [prompt, reply] = read.as_slice() else {
        panic!("two named turns answer two records, got {read:?}")
    };
    assert_eq!((prompt.turn, prompt.role), (1, Role::User));
    assert_eq!((reply.turn, reply.role), (2, Role::Assistant));
    let [user_msg] = prompt.messages.as_slice() else {
        panic!(
            "a turn marker carries no message, got {:?}",
            prompt.messages
        )
    };
    assert_eq!(user_msg.role, ChatRole::User);
    assert!(
        matches!(user_msg.parts.as_slice(), [TranscriptPart::Text(text)] if text == "first prompt")
    );
    let [assistant_msg] = reply.messages.as_slice() else {
        panic!("one turn, one message, got {:?}", reply.messages)
    };
    assert_eq!(assistant_msg.role, ChatRole::Assistant);
    assert!(
        matches!(assistant_msg.parts.as_slice(), [TranscriptPart::Text(text)] if text == "first answer")
    );

    complete_round(&mut s, "third prompt", "third answer");
    assert_eq!(
        s.rewind(9).unwrap_err().to_string(),
        "turn 9 is not recorded: the latest is 6"
    );
}

/// A rewind withdraws the anchor on: no row is removed and no eviction stands
/// where they were, the next prompt takes the id after the newest ever
/// minted, the withdrawn turns stay readable, and replay rebuilds the lot.
#[test]
fn a_rewind_withdraws_the_anchor_on_and_the_next_prompt_takes_the_next_id() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "one");
    complete_round(&mut s, "two", "two");
    complete_round(&mut s, "three", "three");
    s.evict(span(1, 2), None, EditAuthority::Model).unwrap();

    s.rewind(3).expect("a recorded anchor");
    assert_eq!(
        s.context()
            .transcript_index()
            .iter()
            .map(|row| row.location)
            .collect::<Vec<_>>(),
        [
            [Location::Resident].as_slice(),
            [under(1, 2); 2].as_slice(),
            [Location::Withdrawn; 4].as_slice()
        ]
        .concat(),
        "the index still reaches every turn"
    );
    assert_eq!(
        s.context().rendered().len(),
        1,
        "the evicted turns' eviction stands alone"
    );
    assert!(s.context().is_ready());
    assert_eq!(s.context().next_id(), 7);
    assert_eq!(
        s.context()
            .read_transcript(&[3, 4, 5, 6])
            .expect("withdrawn turns read back")
            .len(),
        4
    );
    assert_eq!(
        s.rewind(5).unwrap_err().to_string(),
        "turn 5 was already rewound or cleared away; the earliest you can rewind to is turn 1"
    );

    complete_round(&mut s, "three again", "again");
    assert_eq!(s.context().current_turn(), Some(8));
    s.rewind(1)
        .expect("an evicted anchor starting an eviction may be rewound to");
    assert_eq!(s.context().rendered().len(), 0, "the context may empty");
    assert_eq!(s.context().next_id(), 9);
    assert_eq!(
        s.rewind(1).unwrap_err().to_string(),
        "turn 1 was already rewound or cleared away; nothing has been said since the last \
         /clear or /rewind"
    );
    complete_round(&mut s, "fresh", "fresh");

    let expected = serde_json::to_vec(&s.context().rendered().iter().collect::<Vec<_>>()).unwrap();
    let index = s.context().transcript_index();
    let resumed = read_context(&s);
    assert_eq!(
        serde_json::to_vec(&resumed.rendered().iter().collect::<Vec<_>>()).unwrap(),
        expected
    );
    assert_eq!(resumed.transcript_index(), index);
    assert_eq!(resumed.current_turn(), Some(10));
}

/// A clear is a rewind to the start that keeps the system prompt: one file,
/// one `cleared` line, every turn withdrawn and readable, the next prompt
/// above them all — and it waits for a batch in flight.
#[test]
fn a_clear_withdraws_every_turn_in_the_same_file() {
    let sessions = fixture_dir("clear");
    let mut s = founding(&sessions, "be brief", RecordedGrants::default());
    complete_round(&mut s, "one", "one");
    complete_round(&mut s, "two", "two");
    s.evict(span(3, 4), None, EditAuthority::Model).unwrap();

    s.prepare_clear().expect("clear is admissible");
    clear_root(&mut s);
    assert_eq!(
        fs::read_dir(s.context().run_dir().path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        ["record.jsonl"]
    );
    assert!(
        records(&s)
            .iter()
            .any(|r| matches!(r, Record::Transcript(Transcript::Cleared)))
    );
    assert!(
        s.context()
            .transcript_index()
            .iter()
            .all(|row| row.location == Location::Withdrawn),
        "the evicted turns and their eviction are withdrawn too"
    );
    assert_eq!(
        s.context().rendered().len(),
        0,
        "no eviction survives a clear"
    );
    assert_eq!(&**s.context().system(), "be brief");
    assert!(s.context().is_ready());
    assert_eq!(s.context().read_transcript(&[1, 4]).unwrap().len(), 2);
    complete_round(&mut s, "fresh", "fresh");
    assert_eq!(s.context().current_prompt(), Some(5));

    s.append_user("work".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    assert!(matches!(
        s.prepare_clear(),
        Err(Uncommitted::Refused(ContextFailure::Mutation {
            operation: ContextOperation::Clear,
            state: crate::failure::ContextState::AwaitingToolResults { pending, dispatched: false },
        })) if pending.to_u64() == 1
    ));
}

/// A rewind landing just past an abandoned exchange leaves a withdrawn row
/// newest while the automaton still awaits a reply: no turn is being written,
/// so `read` must not refuse the row.
#[test]
fn the_newest_withdrawn_turn_reads_back() {
    let mut s = fresh_root();
    s.append_user("abandoned".into(), None, Voice::Human, None)
        .unwrap();
    s.quiesce(QuiesceReason::Cancelled).unwrap();
    complete_round(&mut s, "next", "answer");
    s.rewind(2).expect("rewind past the abandoned exchange");
    assert!(s.context().is_awaiting_assistant());
    let read = s
        .context()
        .read_transcript(&[3])
        .expect("nothing is being written");
    assert_eq!(openings(&read), vec!["answer"]);
    s.append_steering("late".into(), Voice::Human, None)
        .expect_err("steering cannot extend a withdrawn turn");
}

/// Both resumes agree with the live session across a clear and a rewind.
#[test]
fn resume_after_a_clear_and_a_rewind_yields_the_live_table() {
    let sessions = fixture_dir("resume-withdrawals");
    let mut live = founding(&sessions, "sys", RecordedGrants::default());
    complete_round(&mut live, "one", "one");
    complete_round(&mut live, "two", "two");
    live.evict(span(1, 2), Some("note".into()), EditAuthority::Model)
        .unwrap();
    clear_root(&mut live);
    complete_round(&mut live, "three", "three");
    complete_round(&mut live, "four", "four");
    live.rewind(7).unwrap();
    let rows = live.context().transcript_index();
    let evictions = live.context().evictions();
    let expected =
        serde_json::to_vec(&live.context().rendered().iter().collect::<Vec<_>>()).unwrap();
    let resumed = read_context(&live);
    assert_eq!(resumed.transcript_index(), rows);
    assert_eq!(resumed.evictions(), evictions);
    assert_eq!(&**resumed.system(), "sys");
    assert_eq!(
        serde_json::to_vec(&resumed.rendered().iter().collect::<Vec<_>>()).unwrap(),
        expected
    );
}

/// The eviction standing at the head — message 0 — or `None` when the
/// context does not open with one.
fn head_eviction(context: &Context) -> Option<String> {
    context
        .rendered()
        .first()
        .and_then(|message| message.content.first_text())
        .filter(|text| text.contains("left your context"))
        .map(str::to_string)
}

/// A run covering an earlier eviction whole nests it: the new eviction stands
/// for both, under its own note, and the earlier stays recorded beneath.
#[test]
fn evict_of_evict_nests_both_evictions_and_keeps_the_suffix() {
    let mut s = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut s, prompt, prompt);
    }
    s.evict(
        span(1, 2),
        Some("the parser is fixed".into()),
        EditAuthority::Model,
    )
    .unwrap();
    s.evict(span(1, 4), None, EditAuthority::Harness).unwrap();

    assert_eq!(s.context().evictions().len(), 2);
    assert_eq!(survey(s.context()), [(1, 4), (5, 5), (6, 6)]);
    let eviction = head_eviction(s.context()).expect("the outer eviction stands at the head");
    assert!(
        eviction.starts_with("[EXARCH // Turns 1–4 have left your context in a forced eviction"),
        "{eviction}"
    );
    assert!(!eviction.contains("the parser is fixed"), "{eviction}");
}

/// The prompt cache reads message 0 byte for byte, so the eviction must
/// depend on its record and nothing else — not on how many times it is
/// rendered, and not on whether the fold was built live or refolded.
#[test]
fn head_eviction_is_a_pure_function_of_the_log() {
    let mut live = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut live, prompt, prompt);
    }
    live.evict(span(1, 4), Some("keep going".into()), EditAuthority::Model)
        .unwrap();
    let first = head_eviction(live.context()).expect("a cut leaves an eviction");
    assert_eq!(head_eviction(live.context()).as_ref(), Some(&first));
    let resumed = read_context(&live);
    assert_eq!(head_eviction(&resumed), Some(first));
}

/// A later cut leaves an eviction of its own, so the provider re-reads from
/// there and message 0 stays byte for byte what it was.
#[test]
fn a_late_cut_leaves_the_head_eviction_untouched() {
    let mut s = fresh_root();
    for prompt in ["one", "two", "three", "four", "five"] {
        complete_round(&mut s, prompt, prompt);
    }
    s.evict(span(1, 4), None, EditAuthority::Harness).unwrap();
    let before = head_eviction(s.context()).expect("a cut leaves an eviction");
    s.evict(span(7, 8), None, EditAuthority::Model).unwrap();
    assert_eq!(head_eviction(s.context()), Some(before));
    assert!(
        s.context()
            .transcript_index()
            .iter()
            .filter(|row| row.kind != ItemKind::Eviction && [7, 8].contains(&row.span.from()))
            .all(|row| row.location == under(7, 8))
    );
    assert_eq!(
        s.context().rendered().len(),
        6,
        "eviction, turns 5 and 6, eviction, turns 9 and 10"
    );
}

/// What comes back from the log is what the model was sent: the records
/// hold the clipped strings, and one rendering serves both.
#[test]
fn read_transcript_reads_evicted_turns_byte_identically() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "answer one");
    complete_round(&mut s, "two", "answer two");
    let before = format!(
        "{:?}",
        s.context().read_transcript(&[1, 2]).expect("in context")
    );
    s.evict(span(1, 2), None, EditAuthority::Harness).unwrap();
    let after = format!(
        "{:?}",
        s.context()
            .read_transcript(&[1, 2])
            .expect("evicted but recorded")
    );
    assert_eq!(after, before);
    assert_eq!(
        s.context().read_transcript(&[9]).unwrap_err(),
        ContextFailure::TurnNotRecorded {
            turn: 9u64.into(),
            reach: Some(4u64.into())
        }
    );
}

/// A locus measures a file, not a path: bytes that changed under a live
/// range are refused as the mismatch they are, not as bad JSON.
#[test]
fn a_record_that_does_not_hash_to_its_locus_is_refused_by_name() {
    let mut s = fresh_root();
    complete_round(&mut s, "alpha", "alpha answered");
    complete_round(&mut s, "beta", "beta answered");
    s.evict(span(1, 2), None, EditAuthority::Harness).unwrap();

    // Equal-length substitution: every locus's byte range still names a
    // whole, well-formed record — just not the one it measured.
    let path = record_path(&s);
    let recorded = fs::read_to_string(&path).expect("record.jsonl is utf-8");
    let rewritten = recorded.replace("alpha", "gamma");
    assert_ne!(recorded, rewritten, "the substitution must reach the log");
    assert_eq!(
        recorded.len(),
        rewritten.len(),
        "the loci's byte ranges must still hold whole records"
    );
    fs::write(&path, &rewritten).expect("rewrite record.jsonl in place");

    let refusal = s
        .context()
        .read_transcript(&[1, 2])
        .expect_err("a record that no longer hashes to its locus is unreadable");
    assert!(
        matches!(
            refusal,
            ContextFailure::ReadBack {
                cause: RecordReadFailure::LocusSealMismatch(_),
                ..
            }
        ),
        "{refusal:?}"
    );
}

/// The index is every turn the transcript holds and every eviction, whatever
/// took it out of the context — and the turn in flight is listed like any
/// other.
#[test]
fn transcript_index_lists_every_item_with_how_it_is_held() {
    let mut s = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut s, prompt, prompt);
    }
    s.evict(span(1, 2), None, EditAuthority::Harness).unwrap();
    s.evict(
        span(3, 4),
        Some("three is answered".into()),
        EditAuthority::Model,
    )
    .unwrap();
    s.append_user("live".into(), None, Voice::Human, None)
        .unwrap();

    let index = s.context().transcript_index();
    assert_eq!(
        index
            .iter()
            .map(|row| (row.span.from(), row.span.to(), row.role, row.location))
            .collect::<Vec<_>>(),
        vec![
            (1, 2, Role::User, Location::Resident),
            (1, 1, Role::User, under(1, 2)),
            (2, 2, Role::Assistant, under(1, 2)),
            (3, 4, Role::User, Location::Resident),
            (3, 3, Role::User, under(3, 4)),
            (4, 4, Role::Assistant, under(3, 4)),
            (5, 5, Role::User, Location::Resident),
            (6, 6, Role::Assistant, Location::Resident),
            (7, 7, Role::User, Location::Resident),
        ]
    );
    assert_eq!(index[0].label, "forced eviction, without a note");
    assert_eq!(index[1].label, "one");
    assert_eq!(index[3].label, "three is answered");
    assert!(index.iter().all(|row| row.bytes > 0));
    assert!(
        index
            .iter()
            .all(|row| [ItemKind::Eviction, ItemKind::Turn(TurnKind::Own)].contains(&row.kind))
    );
}

/// The one turn no read returns is the one being written; the closed
/// turns beside it read back like any other.
#[test]
fn a_transcript_read_refuses_the_turn_being_written() {
    let mut s = fresh_root();
    s.append_user("work".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut s, "call", "result");
    assert_eq!(
        s.context().read_transcript(&[1, 2]).unwrap_err(),
        ContextFailure::CurrentlyWritten(2u64.into())
    );
    assert_eq!(
        s.context()
            .read_transcript(&[1])
            .expect("the closed prompt reads back")
            .len(),
        1
    );
    assert_eq!(
        s.context().read_transcript(&[]).unwrap_err(),
        ContextFailure::EmptySelection
    );
}

/// One search over both sides of the ledger: the freed records read back
/// off `record.jsonl`, the resident ones rendered in place, and the hits
/// in transcript order across the seam between them.
#[test]
fn grep_walks_resident_then_freed() {
    let mut s = fresh_root();
    complete_round(&mut s, "the parser is broken", "I will fix the parser");
    complete_round(&mut s, "the lexer is fine", "nothing to do");
    s.evict(span(1, 2), None, EditAuthority::Harness).unwrap();

    let answer = s
        .context()
        .grep_transcript(&regex(r"\bthe\b"), None)
        .expect("the whole transcript is searchable");
    assert_eq!(answer.total, 3);
    assert_eq!(
        answer
            .hits
            .iter()
            .map(|hit| (hit.span.from(), hit.span.to(), hit.role.clone(), hit.line))
            .collect::<Vec<_>>(),
        vec![
            (1, 1, ChatRole::User, 1),
            (2, 2, ChatRole::Assistant, 1),
            (3, 3, ChatRole::User, 1),
        ]
    );
    assert_eq!(answer.hits[0].text, "the parser is broken");

    let narrowed = s
        .context()
        .grep_transcript(&regex(r"\bthe\b"), Some(&[1, 4]))
        .expect("a list with a gap searches exactly what it names");
    assert_eq!(narrowed.total, 1, "turns 2 and 3 are not searched");
    assert_eq!(narrowed.hits[0].span, Span::single(1));
    assert_eq!(
        s.context()
            .grep_transcript(&regex("parser"), Some(&[9]))
            .unwrap_err(),
        ContextFailure::TurnNotRecorded {
            turn: 9u64.into(),
            reach: Some(4u64.into())
        }
    );
    assert_eq!(
        s.context()
            .grep_transcript(&regex("parser"), Some(&[]))
            .unwrap_err(),
        ContextFailure::EmptySelection
    );
}

/// A pattern that matches everything answers one page, not the whole
/// transcript: `total` is what tells the model to narrow.
#[test]
fn grep_caps_hits_and_reports_total() {
    let mut s = fresh_root();
    let many = (1..=150)
        .map(|n| format!("line {n} matches"))
        .collect::<Vec<_>>()
        .join("\n");
    complete_round(&mut s, "count", &many);

    let answer = s
        .context()
        .grep_transcript(&regex("matches"), None)
        .expect("the whole transcript is searchable");
    assert_eq!(answer.total, 150);
    assert_eq!(answer.hits.len(), 100);
    assert_eq!(answer.hits[0].line, 1);
    assert_eq!(
        answer.hits[99].line, 100,
        "the oldest hundred, in transcript order"
    );
}

#[test]
fn eviction_plan_walks_back_from_the_turn_in_hand() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "one");
    complete_round(&mut s, "two", "two");
    complete_round(&mut s, "three", "three");
    let rows = s.context().context_survey().rows;
    let keep = rows[4].bytes + rows[5].bytes;
    assert_eq!(s.context().plan_forced_eviction(keep), Some(span(1, 4)));
    s.evict(span(1, 4), None, EditAuthority::Harness).unwrap();
    assert_eq!(
        survey(s.context()),
        [(1, 4), (5, 5), (6, 6)],
        "the planned turns left the context"
    );
    assert!(
        !s.context()
            .rendered()
            .iter()
            .any(|message| { message.content.first_text() == Some("one") })
    );
}

/// A turn in hand heavy enough to fill the whole keep budget on its own
/// must never be the one a plan names: that would leave the model with
/// nothing, and the run would be one `resolve_cut` refuses.
#[test]
fn a_plan_never_takes_the_newest_turn() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "one");
    let big = "x".repeat(100_000);
    complete_round(&mut s, "two", &big);
    let keep = s.context().history_bytes() / 2;
    assert_eq!(s.context().plan_forced_eviction(keep), Some(span(1, 3)));
    s.evict(span(1, 3), None, EditAuthority::Harness).unwrap();
    assert_eq!(
        survey(s.context()),
        [(1, 3), (4, 4)],
        "the work in hand must survive the eviction it could not itself be named by"
    );
}

/// Work abandoned before any reply is closed by the next prompt,
/// not by a fabricated one: nothing is recorded in its place, and the
/// model reads it exactly as it lies, the next prompt following.
#[test]
fn abandoned_work_is_kept_whole_and_read_whole() {
    let mut s = fresh_root();
    s.append_user("interrupted".into(), None, Voice::Human, None)
        .unwrap();
    s.quiesce(QuiesceReason::Cancelled).unwrap();
    assert!(s.context().is_ready());
    assert!(
        !records(&s).iter().any(|record| matches!(
            record,
            Record::Transcript(Transcript::AssistantMessage { .. })
        )),
        "no assistant turn the model never took may enter the log"
    );
    complete_round(&mut s, "next", "answer");
    let rendered = s.context().rendered();
    let read: Vec<&str> = rendered
        .iter()
        .filter_map(|message| message.content.first_text())
        .collect();
    assert_eq!(read, vec!["interrupted", "next", "answer"]);
}

/// The work an interrupted turn did stays in the context: an agentic
/// run is one prompt and then many tool turns, and an Esc that dropped
/// them all would leave the model to rediscover its own session.
#[test]
fn abandoned_work_keeps_its_tool_turns_in_context() {
    let mut s = fresh_root();
    s.append_user("run the tool".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut s, "call", "result");
    s.quiesce(QuiesceReason::Cancelled).unwrap();
    complete_round(&mut s, "next", "answer");
    assert_eq!(
        s.context()
            .rendered()
            .iter()
            .map(|message| message.role.clone())
            .collect::<Vec<_>>(),
        vec![
            ChatRole::User,
            ChatRole::Assistant,
            ChatRole::Tool,
            ChatRole::User,
            ChatRole::Assistant
        ]
    );
}

#[test]
fn failed_required_repair_preserves_the_fold_until_resume_commits_it() {
    for bytes in [0, 17] {
        let mut log = fresh_root();
        log.append_user("run".into(), None, Voice::Human, None)
            .unwrap();
        log.append_assistant(assistant_with_tool("owed"), None)
            .unwrap();
        let before = serde_json::to_value(log.context().rendered()).unwrap();
        let prefix = records(&log);
        log.seam().fail_after(bytes);
        let error = log.quiesce(QuiesceReason::Aborted).unwrap_err();
        assert!(
            error.to_string().contains("injected record write failure"),
            "{error}"
        );
        assert!(!log.context().is_ready());
        assert!(log.seam().check_available().is_err());
        assert_eq!(
            serde_json::to_value(log.context().rendered()).unwrap(),
            before
        );
        assert_eq!(
            serde_json::to_value(records(&log)).unwrap(),
            serde_json::to_value(&prefix).unwrap()
        );
        assert!(
            log.append_user("must refuse".into(), None, Voice::Human, None)
                .is_err()
        );

        let mut resumed = recover_root(&log);
        assert!(resumed.context().is_ready());
        assert!(resumed.seam().check_available().is_ok());
        let results: Vec<_> = records(&resumed)
            .into_iter()
            .filter_map(|record| match record {
                Record::Transcript(Transcript::ToolResult(result)) => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(
            results,
            [ToolResult {
                id: "owed".into(),
                content: UNRUN_TOOL_CALL.into()
            }]
        );
        complete_round(&mut resumed, "next", "answer");
        assert!(resumed.context().is_ready());
    }
}

#[test]
fn a_failed_capstone_keeps_the_committed_result() {
    let mut log = fresh_root();
    log.append_user("run".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(assistant_with_tool("reply"), None)
        .unwrap();
    complete_tool(&mut log, "reply", "done");
    let before = serde_json::to_value(log.context().rendered()).unwrap();
    let committed = records(&log);

    log.seam().fail_after(11);
    log.quiesce(QuiesceReason::Replied).unwrap_err();
    assert!(log.context().is_ready(), "the tool result committed");
    assert!(
        log.seam().check_available().is_err(),
        "readiness is not availability"
    );
    assert_eq!(
        serde_json::to_value(log.context().rendered()).unwrap(),
        before
    );
    assert!(
        log.append_user("must refuse".into(), None, Voice::Human, None)
            .is_err()
    );
    let resumed = recover_root(&log);
    assert!(resumed.seam().check_available().is_ok());
    assert_eq!(
        serde_json::to_value(&records(&resumed)[..committed.len()]).unwrap(),
        serde_json::to_value(committed).unwrap()
    );
    assert_eq!(resumed.context().next_id(), log.context().next_id() + 1);
}

/// Tool calls that never ran are the one thing a quiesce still owes: the
/// calls were really made, and a dangling tool-call block is not a legal
/// request.
#[test]
fn quiesce_answers_tool_calls_that_never_ran_and_nothing_else() {
    let mut s = fresh_root();
    s.append_user("run the tool".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    assert!(
        !s.context().is_ready(),
        "outstanding tool calls hold the log"
    );
    s.quiesce(QuiesceReason::Aborted).unwrap();
    assert!(s.context().is_ready());
    assert!(records(&s).iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::ToolResult(result))
            if result.id == "call" && result.content == UNRUN_TOOL_CALL
    )));
    assert!(
        !records(&s).iter().any(|record| matches!(
            record,
            Record::Transcript(Transcript::AssistantMessage { stop_reason: Some(r), .. })
                if r == "aborted"
        )),
        "the answer is owed; a closing assistant turn is not"
    );
    s.append_user("next".into(), None, Voice::Human, None)
        .unwrap();
}

/// A `reply` ends the work it was asked for, so its capstone is earned —
/// and without one the fold could not tell it from an interruption, and
/// would read the whole of that work as its note.
#[test]
fn a_reply_keeps_its_capstone_and_stays_visible() {
    let mut s = fresh_root();
    s.append_user("do the work".into(), None, Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut s, "call", "done");
    s.quiesce(QuiesceReason::Replied).unwrap();
    complete_round(&mut s, "follow-up", "answer");
    assert!(
        s.context().rendered().iter().any(|message| {
            message.content.first_text()
                == Some("[EXARCH // Deliberation ended: replied to parent.]")
        }),
        "a replied turn stays whole in the child's own context"
    );
}

/// A child's opening bookend names the selection it was handed, not the
/// one its parent's file opened with: a spawn may send the child to
/// another model, and a `/model` since has already moved the parent's own.
#[test]
fn a_forked_log_records_the_selection_it_was_handed() {
    let parent = fresh_root();
    let selection = Selected::for_test("child-model");
    let child = fork_selected(&parent, AgentId::new(2), selection.clone());
    let scanned = scanned(parent.context().run_dir());
    assert_eq!(
        scanned.agents[&child.id()].control.model().selected(),
        &selection
    );
    assert_eq!(scanned.agents[&parent.id()].control.model().name(), "model");
}

#[test]
fn a_departed_turn_keeps_no_resident_state() {
    let mut s = fresh_root();
    complete_round(&mut s, "one", "one");
    s.evict(span(1, 2), None, EditAuthority::Model).unwrap();
    assert_eq!(
        s.context().event_count(),
        1,
        "no turn's records are owned any more; the eviction is what stands"
    );
}

#[test]
fn resume_matches_live_after_a_small_edit_sequence_family() {
    for pattern in 0..9 {
        let mut live = fresh_root();
        complete_round(&mut live, "one", "one");
        complete_round(&mut live, "two", "two");
        complete_round(&mut live, "three", "three");
        match pattern {
            0 => {}
            1 => {
                live.evict(span(3, 4), None, EditAuthority::Model).unwrap();
            }
            2 => {
                live.evict(span(1, 4), None, EditAuthority::Harness)
                    .unwrap();
            }
            3 => {
                live.evict(span(1, 2), None, EditAuthority::Model).unwrap();
                live.evict(span(3, 4), None, EditAuthority::Model).unwrap();
            }
            4 => {
                live.evict(span(1, 4), Some("halfway".into()), EditAuthority::Harness)
                    .unwrap();
                live.evict(span(5, 6), None, EditAuthority::Model).unwrap();
            }
            5 => {
                live.evict(span(3, 4), None, EditAuthority::Model).unwrap();
                complete_round(&mut live, "four", "four");
            }
            6 => {
                live.evict(span(1, 2), None, EditAuthority::Harness)
                    .unwrap();
                live.evict(span(1, 4), Some("second cut".into()), EditAuthority::Model)
                    .unwrap();
            }
            7 => {
                let emit = live.seam();
                emit.emit_or_end(Forensic::Error {
                    text: "forensics".into(),
                });
                emit.emit_or_end(Forensic::Nudge {
                    cause: "retry".into(),
                    spent: Some(Spent { used: 1, max: 2 }),
                });
            }
            8 => {
                live.evict(span(1, 2), None, EditAuthority::Harness)
                    .unwrap();
                live.rewind(3).unwrap();
                complete_round(&mut live, "three again", "again");
            }
            _ => unreachable!(),
        }
        let expected =
            serde_json::to_vec(&live.context().rendered().iter().collect::<Vec<_>>()).unwrap();
        let resumed = read_context(&live);
        assert!(resumed.is_ready());
        assert_eq!(
            serde_json::to_vec(&resumed.rendered().iter().collect::<Vec<_>>()).unwrap(),
            expected,
            "pattern {pattern}"
        );
    }
}

/// A departed turn's address is not written down anywhere: the fold mints
/// it from the loci the records arrived with, so a resumed session reads
/// the same bytes back with nothing carried over but the file.
#[test]
fn a_departed_turn_reads_back_after_resume() {
    let mut live = fresh_root();
    complete_round(&mut live, "one", "answer one");
    complete_round(&mut live, "two", "answer two");
    live.evict(span(1, 2), None, EditAuthority::Harness)
        .unwrap();
    let before = format!(
        "{:?}",
        live.context().read_transcript(&[1, 2]).expect("evicted")
    );
    let resumed = read_context(&live);
    assert_eq!(
        survey(&resumed),
        [(1, 2), (3, 3), (4, 4)],
        "the cut crossed the resume"
    );
    let after = format!(
        "{:?}",
        resumed
            .read_transcript(&[1, 2])
            .expect("the pointer was rebuilt by the fold alone")
    );
    assert_eq!(after, before);
}

/// A `mnemon` helper in the parent's run, opened with its witnessed link.
fn mnemon(parent: &AgentLog, child_id: AgentId) -> AgentLog {
    fork_selected(parent, child_id, Selected::for_test("model"))
}

fn fork_selected(parent: &AgentLog, child: AgentId, selected: Selected) -> AgentLog {
    let started = Started {
        name: format!("child-{child}"),
        selected,
        grants: RecordedGrants::default(),
    };
    let (link, seeds) = parent.prepare_inheritance();
    let spawn = Decision::Birth(Birth {
        child,
        actor: parent.id(),
        started: started.clone(),
        kind: BirthKind::Helper {
            task: "task".into(),
            inherited: Some(link),
        },
        system: String::new(),
        rows: vec![
            Forensic::HarnessResult {
                text: "spawned in test".into(),
            }
            .into(),
        ],
    });
    let run = parent.seam().run();
    let mut actor = parent.context().clone();
    let birth = run
        .write(spawn, Some(&mut actor))
        .unwrap()
        .commits
        .pop()
        .unwrap();
    AgentLog::born(
        run.emitter(child),
        parent.context().run_dir(),
        &started,
        &birth,
        Some(seeds),
    )
}

fn seed_has_a_tool_call(log: &AgentLog) -> bool {
    log.context().rendered().iter().any(|message| {
        message
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::ToolCall(_)))
    })
}

/// An `Evicted` record with no id of its own glues onto whatever turn is
/// still open, so an eviction run mid-batch lands right after the
/// dangling assistant frame rather than replacing it. The seed must still
/// cut at the tool call, not at the eviction that followed it.
#[test]
fn a_seed_cut_never_owes_a_tool_result() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    parent
        .append_user("two".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call-1"), None)
        .unwrap();
    parent
        .evict(span(1, 2), None, EditAuthority::Model)
        .unwrap();

    let child = mnemon(&parent, AgentId::new(1));
    assert!(
        !seed_has_a_tool_call(&child),
        "a mnemon seed must never carry an unanswered tool call"
    );
    assert!(
        child
            .context()
            .rendered()
            .iter()
            .any(|message| message.content.first_text() == Some("two")),
        "the prompt behind the dangling call must still seed"
    );
}

/// The plain in-batch fork: no edit lands after the dangling assistant
/// frame, so the frame itself is the turn's last record, and the cut
/// must still land in front of it.
#[test]
fn a_seed_cut_never_owes_a_tool_result_with_no_edit() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    parent
        .append_user("two".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call-1"), None)
        .unwrap();

    let child = mnemon(&parent, AgentId::new(1));
    assert!(
        !seed_has_a_tool_call(&child),
        "the plain in-batch fork must not regress"
    );
    assert!(
        child
            .context()
            .rendered()
            .iter()
            .any(|message| message.content.first_text() == Some("two")),
    );
}

/// A turn's transcript copy is where it was first recorded. The seed cuts
/// in front of the dangling tool call, so the child's own copy of that
/// turn is short — and the read still answers the call, off the parent's
/// file, before and after the child evicts the turn.
#[test]
fn a_seeded_turn_reads_back_from_its_origin() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    parent
        .append_user("two".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call-1"), None)
        .unwrap();

    let mut child = mnemon(&parent, AgentId::new(1));
    assert!(
        !seed_has_a_tool_call(&child),
        "the child's own copy of the turn stops in front of the call"
    );
    let read = child
        .context()
        .read_transcript(&[3, 4])
        .expect("the turn is recorded in the parent's file");
    let called = |read: &[TranscriptTurn]| {
        read.iter()
            .flat_map(|turn| &turn.messages)
            .flat_map(|message| &message.parts)
            .any(|part| matches!(part, TranscriptPart::Program { source, .. } if source == "pwd"))
    };
    assert!(
        called(&read),
        "the origin answers the whole turn, not the seed's short copy"
    );

    complete_round(&mut child, "the child's own", "answer");
    child
        .evict(span(1, 4), None, EditAuthority::Harness)
        .unwrap();
    let departed = child
        .context()
        .read_transcript(&[3, 4])
        .expect("eviction points at the copy, never at the seed");
    assert_eq!(format!("{departed:?}"), format!("{read:?}"));
    assert!(called(&departed));
}

fn openings(read: &[TranscriptTurn]) -> Vec<&str> {
    read.iter()
        .flat_map(|turn| &turn.messages)
        .filter_map(|message| match message.parts.first() {
            Some(TranscriptPart::Text(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The lineage is one address space: what the parent evicted before the
/// fork is still the child's to read, under the number the parent gave
/// it, and the child's own ids start above every one of them.
#[test]
fn a_mnemon_child_reads_an_ancestors_evicted_turns_and_mints_ids_above_it() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three", "four"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent
        .evict(span(1, 6), None, EditAuthority::Harness)
        .unwrap();

    let mut child = mnemon(&parent, AgentId::new(1));
    let lines = commits(child.seam());
    let [head] = lines.as_slice() else {
        panic!("an inherited opening is one line");
    };
    assert_eq!(head.prev(), 0);
    assert_eq!(
        head.records().first.locus().seq().index(),
        1,
        "the actor's row retains global slot zero"
    );
    let [task, inherited, system] = head.records().rest.as_slice() else {
        panic!("inheritance and system follow the head");
    };
    assert!(matches!(
        head.records().first.value(),
        Record::Control(Control::SessionStarted { lineage, .. })
            if *lineage == (Lineage::Helper { parent: parent.id() })
    ));
    assert!(
        matches!(task.value(), Record::Control(Control::Posted(Post { sender: Sender::Agent { from }, .. })) if *from == parent.id())
    );
    assert!(matches!(
        inherited.value(),
        Record::Transcript(Transcript::Inherited { turns, evictions })
            if turns.iter().map(|link| link.row.id).eq(1..=8) && *evictions == parent.context().evictions()
    ));
    assert!(
        matches!(system.value(), Record::Transcript(Transcript::System { text }) if text.is_empty())
    );
    assert_eq!(
        survey(child.context()),
        [(1, 6), (7, 7), (8, 8)],
        "the parent's eviction and surviving turns cross under the parent's own ids"
    );
    complete_round(&mut child, "the child's own", "answer");
    assert_eq!(child.context().current_prompt(), Some(9));

    let read = child
        .context()
        .read_transcript(&[3, 4])
        .expect("an ancestor's evicted turns are in the lineage's transcript");
    assert_eq!(
        read.iter().map(|turn| turn.turn).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(
        read.iter().map(|turn| turn.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant]
    );
    assert_eq!(openings(&read), vec!["two", "two"]);

    let mut grandchild = mnemon(&child, AgentId::new(2));
    let read = grandchild
        .context()
        .read_transcript(&[3, 4])
        .expect("two links back is still the same transcript");
    assert_eq!(openings(&read), vec!["two", "two"]);
    complete_round(&mut grandchild, "the grandchild's own", "answer");
    assert_eq!(grandchild.context().current_prompt(), Some(11));
}

/// A fork reads origin loci regardless of whether the linked turns are resident or evicted.
#[test]
fn turns_split_across_a_fork_read_back_from_both_agents() {
    let mut parent = fresh_root();
    parent
        .append_user("work on the parser".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut parent, "call", "result");
    parent
        .append_assistant(ChatMessage::assistant("done"), None)
        .unwrap();
    parent
        .evict(span(2, 2), None, EditAuthority::Harness)
        .unwrap();

    let child = mnemon(&parent, AgentId::new(1));
    let read = child
        .context()
        .read_transcript(&[1, 2, 3])
        .expect("both halves are in the lineage's transcript");
    assert_eq!(
        read.iter().map(|turn| turn.turn).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        read.iter()
            .flat_map(|turn| &turn.messages)
            .map(|message| message.role.clone())
            .collect::<Vec<_>>(),
        vec![
            ChatRole::User,
            ChatRole::Assistant,
            ChatRole::Tool,
            ChatRole::Assistant
        ],
        "eviction and inheritance preserve the prompt, call, result and reply order"
    );
}

/// A `/rewind` at a ready boundary can leave a parent with no turn in
/// context at all; the ids it minted are still spent, and the child says
/// so.
#[test]
fn an_empty_parent_context_still_floors_the_childs_first_id() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    complete_round(&mut parent, "two", "two");
    parent.rewind(1).unwrap();
    assert_eq!(parent.context().context_survey().rows.len(), 0);

    let mut child = mnemon(&parent, AgentId::new(1));
    assert_eq!(child.context().context_survey().rows.len(), 0);
    child
        .append_user("first".into(), None, Voice::Human, None)
        .unwrap();
    assert_eq!(child.context().current_prompt(), Some(5));
}

/// A pointer whose file will not answer refuses the turn behind it by
/// path and by the fault the read actually met — a line that will not
/// read back, or a file that will not open — and never by calling an
/// turn the lineage recorded unrecorded. Nothing remembers the
/// break, so the second read tries the file again.
#[test]
fn a_broken_ancestry_link_is_refused_by_path_and_fault() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "first", "first");
    let child = mnemon(&parent, AgentId::new(1));
    let path = record_path(&parent);
    let bytes = fs::read_to_string(&path).unwrap().replace("first", "other");
    fs::write(&path, bytes).unwrap();
    let err = child.context().read_transcript(&[1]).unwrap_err();
    assert!(
        matches!(err, ContextFailure::ReadBack { source, record, cause: RecordReadFailure::LocusSealMismatch(_), .. }
        if source == parent.id().get().into() && record == ral_core::text::quote_native(path.as_os_str()))
    );
}

/// A pointer names its session by id and is read back against the run's
/// `sessions/` directory, so a run moved whole still resumes and its inherited
/// turns still read back. What resumes is a root that inherited, as `/branch`
/// makes one: a fork's child is no root, and refuses.
#[test]
fn a_moved_run_resumes_and_reads_its_inherited_turns_back() {
    let owner = fixture_dir("movable");
    let run = owner.create_dir("original").unwrap();
    let mut parent = founding(&run, "", RecordedGrants::default());
    complete_round(&mut parent, "one", "answer one");
    let child = mnemon(&parent, AgentId::new(1));
    let id = child.id();
    drop((child, parent, run));
    fs::rename(owner.path().join("original"), owner.path().join("moved")).unwrap();
    let moved = owner.dir("moved").unwrap();
    let back = scanned(&moved);
    let context = back.agents[&id].context.as_ref().unwrap();
    assert_eq!(
        openings(&context.read_transcript(&[1, 2]).unwrap()),
        ["one", "answer one"]
    );
}

/// The link is folded, not just recorded: replaying it rebuilds the
/// parent's rows and its evictions, so a resume covers an inherited context
/// as it covers an evicted one — and the eviction at the child's head, being
/// that same projection, carries the parent's own note. The ancestor is a
/// session of the same run, since a pointer names its session by id.
#[test]
fn scan_rebuilds_the_same_rows_and_evictions_across_a_link() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent
        .evict(span(1, 2), Some("inner".into()), EditAuthority::Model)
        .unwrap();
    parent
        .evict(span(1, 4), Some("outer".into()), EditAuthority::Model)
        .unwrap();
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "child", "answer");
    let back = read_context(&child);
    assert_eq!(back.transcript_index(), child.context().transcript_index());
    assert_eq!(back.evictions(), child.context().evictions());
    assert_eq!(
        serde_json::to_value(back.rendered()).unwrap(),
        serde_json::to_value(child.context().rendered()).unwrap()
    );
}

/// The index is the whole lineage's table, in id order: a child inherits
/// every turn and eviction its ancestry recorded, `location` as the parent had
/// it, and its own turns land above them.
#[test]
fn transcript_index_carries_the_inherited_table() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent
        .evict(span(1, 4), None, EditAuthority::Harness)
        .unwrap();

    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "four", "four");

    let index = child.context().transcript_index();
    let inherited = ItemKind::Turn(TurnKind::Inherited);
    let own = ItemKind::Turn(TurnKind::Own);
    assert_eq!(
        index
            .iter()
            .map(|row| (row.span.from(), row.span.to(), row.kind, row.location))
            .collect::<Vec<_>>(),
        vec![
            (1, 4, ItemKind::Eviction, Location::Resident),
            (1, 1, inherited, under(1, 4)),
            (2, 2, inherited, under(1, 4)),
            (3, 3, inherited, under(1, 4)),
            (4, 4, inherited, under(1, 4)),
            (5, 5, inherited, Location::Resident),
            (6, 6, inherited, Location::Resident),
            (7, 7, own, Location::Resident),
            (8, 8, own, Location::Resident),
        ]
    );
    assert_eq!(index[1].label, "one");
}

/// One search over the whole lineage: the child's resident turns, its own
/// freed records, and then the ancestor's file — in transcript order
/// across all three, and never the same turn twice.
#[test]
fn grep_walks_resident_then_freed_then_ancestors() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    complete_round(&mut parent, "the lexer is fine", "nothing to do");
    parent
        .evict(span(1, 2), None, EditAuthority::Harness)
        .unwrap();

    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    child
        .evict(span(3, 4), None, EditAuthority::Harness)
        .unwrap();

    let answer = child
        .context()
        .grep_transcript(&regex(r"\bthe\b"), None)
        .expect("the lineage's whole transcript is searchable");
    assert_eq!(answer.total, 4);
    assert_eq!(
        answer
            .hits
            .iter()
            .map(|hit| (hit.span.from(), hit.role.clone()))
            .collect::<Vec<_>>(),
        vec![
            (1, ChatRole::User),
            (2, ChatRole::Assistant),
            (3, ChatRole::User),
            (5, ChatRole::User),
        ]
    );
    assert_eq!(answer.hits[0].text, "the parser is broken");
}

/// Both whole and narrowed searches refuse unreadable evidence.
#[test]
fn an_unnarrowed_grep_refuses_unreadable_inherited_evidence() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    let source = record_path(&parent);
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    fs::remove_file(&source).unwrap();
    for scope in [None, Some([1, 2].as_slice())] {
        let refusal = child
            .context()
            .grep_transcript(&regex(r"\bthe\b"), scope)
            .unwrap_err();
        assert!(
            matches!(refusal, ContextFailure::ReadBack { turn, record, cause: RecordReadFailure::Io(_), .. }
            if turn == 1u64.into() && record == ral_core::text::quote_native(source.as_os_str()))
        );
    }
}

mod acceptance;
mod decision;
mod dispatch;
mod repeat;

/// A fork after a clear or a rewind carries the withdrawn rows as such: no
/// eviction stands for them, and the child can still read them.
#[test]
fn a_fork_carries_withdrawn_rows_unmarked_and_readable() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent.rewind(3).unwrap();
    let child = mnemon(&parent, AgentId::new(1));
    assert_eq!(
        child
            .context()
            .transcript_index()
            .iter()
            .map(|row| row.location)
            .collect::<Vec<_>>(),
        [
            [Location::Resident; 2].as_slice(),
            [Location::Withdrawn; 4].as_slice()
        ]
        .concat()
    );
    assert_eq!(
        child.context().rendered().len(),
        2,
        "turns 1 and 2, and no eviction for the rest"
    );
    assert_eq!(
        openings(&child.context().read_transcript(&[3, 4]).unwrap()),
        vec!["two", "two"]
    );

    let mut cleared = fresh_root();
    complete_round(&mut cleared, "one", "one");
    clear_root(&mut cleared);
    let child = mnemon(&cleared, AgentId::new(1));
    assert_eq!(child.context().rendered().len(), 0);
    assert_eq!(
        openings(&child.context().read_transcript(&[1]).unwrap()),
        vec!["one"]
    );
}

/// A fork's resident rows are read through their pointers, each cut to its
/// admissible prefix and weighing what the parent's did; a grandchild's
/// pointers lead to the grandparent's file.
#[test]
fn a_forks_resident_rows_are_read_through_their_pointers() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    parent
        .append_user("two".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call"), None)
        .unwrap();

    let child = mnemon(&parent, AgentId::new(1));
    let weights = |log: &AgentLog| {
        log.context()
            .context_survey()
            .rows
            .iter()
            .map(|row| (row.span.from(), row.bytes))
            .collect::<Vec<_>>()
    };
    let (theirs, ours) = (weights(&parent), weights(&child));
    assert_eq!(&ours[..3], &theirs[..3], "closed turns weigh the same");
    assert_eq!(ours[3], (4, 0), "the turn owing a result loses its tail");
    assert_eq!(child.context().rendered().len(), 3);

    let grandchild = mnemon(&child, AgentId::new(2));
    assert_eq!(weights(&grandchild), ours);
    assert_eq!(
        openings(&grandchild.context().read_transcript(&[1, 2]).unwrap()),
        vec!["one", "one"]
    );
    fs::remove_file(record_path(&parent)).unwrap();
    assert!(
        grandchild.context().read_transcript(&[1]).is_err(),
        "the grandchild's pointers lead to the grandparent's own file"
    );
}

/// Inheritance is built from the context in memory: damage to the record on
/// disk neither refuses nor ends the fork's preflight.
#[test]
fn fork_preflight_reads_nothing_from_the_record() {
    for damage in [
        (|source: &Path| fs::remove_file(source).unwrap()) as fn(&Path),
        |source| {
            let bytes = fs::read_to_string(source)
                .unwrap()
                .replace("alpha", "gamma");
            fs::write(source, bytes).unwrap();
        },
    ] {
        let mut parent = fresh_root();
        complete_round(&mut parent, "alpha", "alpha");
        let source = record_path(&parent);
        let intact = parent.prepare_inheritance();
        damage(&source);
        let damaged = fs::read(&source).ok();
        let (link, seeds) = parent.prepare_inheritance();
        assert_eq!(link, intact.0);
        assert_eq!(format!("{seeds:?}"), format!("{:?}", intact.1));
        assert!(parent.seam().fault().is_none());
        assert_eq!(fs::read(&source).ok(), damaged);
    }
}

#[test]
fn context_mutation_refusals_keep_operation_state_role_and_result_ids() {
    use crate::failure::{ContextOperation, ContextState, ProviderMessageRole};
    let mut log = fresh_root();
    assert_eq!(
        log.render_messages().unwrap_err(),
        ContextFailure::Mutation {
            operation: ContextOperation::RenderRequest,
            state: ContextState::ReadyForUser,
        }
    );
    log.append_user("question".into(), None, Voice::Human, None)
        .unwrap();
    let bytes = log.context().run_dir().read(RECORD).unwrap();
    let syncs = log.seam().sync_count();
    assert!(matches!(
        log.append_assistant(ChatMessage::user("wrong role"), None),
        Err(Uncommitted::Refused(ContextFailure::AssistantRole(
            ProviderMessageRole::User
        )))
    ));
    let reply =
        |ids: [&str; 2]| ChatMessage::assistant(ids.into_iter().map(tool_call).collect::<Vec<_>>());
    for (ids, expected) in [
        (["a", ""], ContextFailure::EmptyCallId),
        (["a", "a"], ContextFailure::RepeatedCallId("a".into())),
    ] {
        assert!(
            matches!(log.append_assistant(reply(ids), None), Err(Uncommitted::Refused(cause)) if cause == expected)
        );
    }
    assert_eq!(log.context().run_dir().read(RECORD).unwrap(), bytes);
    assert_eq!(log.seam().sync_count(), syncs);
    assert_eq!(log.context().pending_calls().count(), 0);
    log.append_assistant(reply(["a", "b"]), None).unwrap();
    let result = |id: &str| ToolResult {
        id: id.into(),
        content: String::new(),
    };
    let bytes = log.context().run_dir().read(RECORD).unwrap();
    let shown = || {
        Forensic::Error {
            text: "not a shell call".into(),
        }
        .into()
    };
    assert!(
        matches!(log.complete_tool_call(result("a"), false), Err(Uncommitted::Refused(ContextFailure::Mutation {
        operation: ContextOperation::CompleteCall,
        state: ContextState::AwaitingToolResults { pending, dispatched: false },
    })) if pending.to_u64() == 2)
    );
    for refused in [
        log.begin_for_test("b".into(), "pwd".into(), "working".into()),
        log.answer_call(shown(), result("b")),
    ] {
        assert!(
            matches!(refused, Err(Uncommitted::Refused(ContextFailure::NotNextCall { next, got })) if next == "a" && got == "b")
        );
    }
    assert_eq!(log.context().run_dir().read(RECORD).unwrap(), bytes);
    assert_eq!(log.seam().sync_count(), syncs);
    assert_eq!(
        log.context().pending_calls().collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(log.context().in_flight().is_none());

    log.begin_for_test("a".into(), "pwd".into(), "working".into())
        .unwrap();
    let bytes = log.context().run_dir().read(RECORD).unwrap();
    let dispatch = log.context().in_flight().unwrap().clone();
    for (operation, refused) in [
        (
            ContextOperation::DispatchCall,
            log.begin_for_test("a".into(), "pwd".into(), "working".into()),
        ),
        (
            ContextOperation::AnswerCall,
            log.answer_call(shown(), result("a")),
        ),
    ] {
        assert!(
            matches!(refused, Err(Uncommitted::Refused(ContextFailure::Mutation {
            operation: got,
            state: ContextState::AwaitingToolResults { pending, dispatched: true },
        })) if got == operation && pending.to_u64() == 2)
        );
    }
    assert!(
        matches!(log.complete_tool_call(result("b"), false), Err(Uncommitted::Refused(ContextFailure::NotNextCall { next, got })) if next == "a" && got == "b")
    );
    assert_eq!(log.context().run_dir().read(RECORD).unwrap(), bytes);
    assert_eq!(log.seam().sync_count(), syncs + 1);
    assert_eq!(
        log.context().pending_calls().collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(log.context().in_flight(), Some(&dispatch));
}

#[test]
fn a_live_append_failure_remains_recording_unavailable_before_the_fold_moves() {
    let mut log = fresh_root();
    let before = log.context().log_len();
    log.seam().fail_after(0);
    let Err(Uncommitted::Unavailable(unavailable)) =
        log.append_user("question".into(), None, Voice::Human, None)
    else {
        panic!("an append failure ends the recorder, not a refusal")
    };
    assert!(
        matches!(unavailable.failure(), crate::failure::RecordingFailure::Recording { stage, .. }
        if stage == crate::failure::RecordingStage::Append)
    );
    assert_eq!(log.context().log_len(), before);
    assert!(log.check_available().is_err());
}

#[test]
fn recorded_grants_persist_across_founding_and_scan() {
    let run = fixture_dir("grants-persist");
    let grants = RecordedGrants::seal(ral_core::authority::policy::GrantStack::root());
    let log = founding(&run, "sys", grants.clone());
    let lines = commits(log.seam());
    let [head] = lines.as_slice() else {
        panic!("a root opening is one line")
    };
    assert_eq!(head.agent(), log.id());
    assert!(
        matches!(head.values().as_slice(), [Record::Control(Control::SessionStarted { lineage: Lineage::Found { resumable: true }, started }), Record::Transcript(Transcript::System { text })]
        if started.grants == grants && text == "sys")
    );
    let back = scanned(&run);
    let agent = &back.agents[&log.id()];
    assert_eq!(agent.started.grants, grants);
    assert_eq!(&**agent.context.as_ref().unwrap().system(), "sys");
}

#[test]
fn a_live_forged_inheritance_of_departed_turns_is_refused_and_cuts_the_root() {
    let forgeries: [fn(&mut Inherited); 3] = [
        |link| {
            link.evictions.push(Eviction {
                span: span(4, 6),
                note: Some("forged eviction".into()),
                by: EditAuthority::Model,
            });
        },
        |link| link.turns[2].row.location = under(2, 5),
        |link| {
            link.turns
                .retain(|row| row.row.location != Location::Withdrawn);
        },
    ];
    for forge in forgeries {
        let mut parent = fresh_root();
        for k in 1..=4 {
            complete_round(&mut parent, &format!("prompt {k}"), &format!("reply {k}"));
        }
        for (from, to, note) in [(3, 4, "inner"), (2, 5, "outer")] {
            parent
                .evict(span(from, to), Some(note.into()), EditAuthority::Model)
                .unwrap();
        }
        parent.rewind(7).unwrap();
        let (actor, _) = parent.prepare_inheritance();
        assert_eq!(actor.turns[2].row.location, under(3, 4));
        assert_eq!(actor.turns[6].row.location, Location::Withdrawn);
        let mut forged = actor.clone();
        forge(&mut forged);
        assert_ne!(actor, forged);
        let id = AgentId::new(1);
        let spawn = Decision::Birth(Birth {
            child: id,
            actor: parent.id(),
            started: Started {
                name: "invalid".into(),
                selected: Selected::for_test("model"),
                grants: parent.grants().clone(),
            },
            kind: BirthKind::Helper {
                task: "task".into(),
                inherited: Some(forged),
            },
            system: String::new(),
            rows: vec![
                Forensic::HarnessResult {
                    text: "attempted spawn".into(),
                }
                .into(),
            ],
        });
        let dir = parent.context().run_dir();
        let before = dir.read(RECORD).unwrap();
        let run = parent.seam().run();
        let mut actor_context = parent.context().clone();
        assert!(matches!(
            run.write(spawn, Some(&mut actor_context)),
            Err(Unavailable::Ended)
        ));
        assert_eq!(dir.read(RECORD).unwrap(), before);
        assert!(!run.has_head(id));
        assert!(matches!(
            parent.seam().fault().unwrap().cause(),
            Cause::Refused(_)
        ));
    }
}
