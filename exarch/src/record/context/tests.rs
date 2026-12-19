use super::render::render_eviction;
use super::table::holder;
use super::*;
use crate::failure::{ContextFailure, WithdrawalEvidence};
use crate::record::{
    AgentId, AgentLog, Forensic, GrepHit, Inherited, Opening, RECORD, Selected, Seq, Sum,
    ToolResult, Uncommitted, Voice, fixture_dir,
};
use regex::Regex;
use std::io::Write as _;

/// A turn in the context. Its records are elided: every fold under test
/// here reads `bytes`, never the material.
fn here(id: u64, role: Role, label: &str, bytes: usize) -> Turn {
    Turn {
        id,
        role,
        kind: TurnKind::Own,
        label: label.to_string(),
        bytes,
        body: Body::Here {
            records: Vec::new(),
            origin: None,
        },
    }
}

fn material_here(id: u64, role: Role, bytes: usize) -> Turn {
    let record = match role {
        Role::User => Transcript::UserPrompt {
            turn: id,
            text: "material".into(),
            voice: Voice::Human,
            preface: None,
        },
        Role::Assistant => Transcript::AssistantMessage {
            turn: id,
            message: ChatMessage::assistant("material"),
            stop_reason: None,
        },
    };
    Turn {
        body: Body::Here {
            records: vec![Recorded::new(
                Locus::placeholder(Seq::new(id, 0)),
                0,
                record,
            )],
            origin: None,
        },
        ..here(id, role, "", bytes)
    }
}

/// A turn under the eviction over `holder`.
fn there(id: u64, holder: Span, role: Role, label: &str, bytes: usize) -> Turn {
    Turn {
        body: Body::Evicted {
            at: Pointer {
                source: AgentId::new(0),
                loci: Vec::new(),
            },
            under: holder,
        },
        ..here(id, role, label, bytes)
    }
}

fn context(turns: Vec<Turn>, evictions: Vec<Eviction>) -> Context {
    Context {
        table: Table::seeded(AgentId::new(0), fixture_dir(), turns, evictions),
        ..Context::new(AgentId::new(0), fixture_dir())
    }
}

/// The model writes a note; a forced eviction has none.
fn by(note: Option<&str>) -> EditAuthority {
    if note.is_some() {
        EditAuthority::Model
    } else {
        EditAuthority::Harness
    }
}

fn span(from: u64, to: u64) -> Span {
    Span::new(from, to).expect("a test names a run first turn first")
}

fn eviction(from: u64, to: u64, note: Option<&str>) -> Eviction {
    Eviction {
        span: span(from, to),
        note: note.map(str::to_string),
        by: by(note),
    }
}

fn under(from: u64, to: u64) -> Location {
    Location::Evicted(span(from, to))
}

/// One record through the live fold. The table is what these tests read,
/// so a placeholder locus is address enough.
fn step(context: &mut Context, protocol: Transcript) -> Result<(), Refusal> {
    let seq = Seq::new(context.log_len() as u64 + 1, 0);
    context
        .step_transcript(Recorded::new(Locus::placeholder(seq), 0, protocol))
        .map_err(Refusal::from)
}

/// Evict through the fold, as a recorded cut does.
fn evict(context: &mut Context, from: u64, to: u64, note: Option<&str>) -> Result<(), Refusal> {
    step(context, Transcript::Evicted(eviction(from, to, note)))
}

fn prompt(context: &mut Context, text: &str) {
    let turn = context.next_id();
    step(
        context,
        Transcript::UserPrompt {
            turn,
            text: text.into(),
            voice: Voice::Human,
            preface: None,
        },
    )
    .expect("a prompt at rest");
}

fn reply(context: &mut Context, text: &str) {
    let turn = context.next_id();
    step(
        context,
        Transcript::AssistantMessage {
            turn,
            message: ChatMessage::assistant(text),
            stop_reason: None,
        },
    )
    .expect("a reply where one is awaited");
}

/// An assistant turn that calls a tool, and the result answering it.
fn call(context: &mut Context, result: &str) {
    let turn = context.next_id();
    step(
        context,
        Transcript::AssistantMessage {
            turn,
            message: called(None),
            stop_reason: None,
        },
    )
    .expect("a call where a reply is awaited");
    step(context, Transcript::ToolDispatched { id: "t1".into() })
        .expect("the first call can be dispatched");
    step(
        context,
        Transcript::ToolResult(ToolResult {
            id: "t1".into(),
            content: result.into(),
        }),
    )
    .expect("the result the call awaits");
}

/// `n` closed exchanges through the live fold: leaves `1..=2n`, prompts odd.
fn exchanges(n: u64) -> Context {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    for k in 1..=n {
        prompt(&mut context, &format!("prompt {k}"));
        reply(&mut context, &format!("reply {k}"));
    }
    context
}

/// A log on disk, for what reads records back through their pointers.
fn log() -> AgentLog {
    AgentLog::for_test(AgentId::new(0), "model").expect("log").0
}

fn cut(log: &mut AgentLog, from: u64, to: u64, note: Option<&str>) {
    log.evict(span(from, to), note.map(str::to_string), by(note))
        .expect("a legal cut");
}

fn rounds(log: &mut AgentLog, n: u64) {
    for k in 1..=n {
        log.append_user(format!("prompt {k}"), None, Voice::Human, None)
            .unwrap();
        log.append_assistant(ChatMessage::assistant(format!("reply {k}")), None)
            .unwrap();
    }
}

fn wire(context: &Context) -> Vec<u8> {
    serde_json::to_vec(&context.rendered()).expect("messages serialise")
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a test pattern is a regex")
}

/// An item as a test spells it: a turn by its id, an eviction by its span.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    T(u64),
    R(u64, u64),
}

use Shown::{R, T};

impl Shown {
    fn of(item: &Item<'_>) -> Self {
        match item {
            Item::Turn(turn) => T(turn.id),
            Item::Eviction((eviction, _)) => R(eviction.span.from(), eviction.span.to()),
        }
    }

    fn row(row: &SpanRow) -> Self {
        match row.kind {
            ItemKind::Eviction => R(row.span.from(), row.span.to()),
            ItemKind::Turn(_) => T(row.span.from()),
        }
    }
}

fn frontier(context: &Context) -> Vec<Shown> {
    context.table.frontier().iter().map(Shown::of).collect()
}

fn index(context: &Context) -> Vec<(Shown, Location)> {
    context
        .transcript_index()
        .iter()
        .map(|row| (Shown::row(row), row.location))
        .collect()
}

fn locations(context: &Context) -> Vec<(u64, Location)> {
    context
        .table
        .turns()
        .iter()
        .map(|turn| (turn.id, turn.location()))
        .collect()
}

fn texts(context: &Context) -> Vec<String> {
    context
        .rendered()
        .iter()
        .map(|message| message.content.first_text().unwrap_or_default().to_string())
        .collect()
}

fn called(desc: Option<&str>) -> ChatMessage {
    let mut args = serde_json::json!({ "command": "ls" });
    if let Some(desc) = desc {
        args["description"] = serde_json::json!(desc);
    }
    ChatMessage::assistant(vec![ContentPart::ToolCall(crate::provider::ToolCall {
        call_id: "t1".into(),
        fn_name: "ral".into(),
        fn_arguments: args,
        thought_signatures: None,
    })])
}

const BATCH: [&str; 3] = ["a", "c", "b"];

fn batch(ids: &[&str]) -> ChatMessage {
    ChatMessage::assistant(
        ids.iter()
            .map(|&id| {
                ContentPart::ToolCall(crate::provider::ToolCall {
                    call_id: id.into(),
                    fn_name: "ral".into(),
                    fn_arguments: serde_json::json!({"command": "pwd", "description": "locate"}),
                    thought_signatures: None,
                })
            })
            .collect::<Vec<_>>(),
    )
}

fn batch_turn(ids: &[&str]) -> Transcript {
    Transcript::AssistantMessage {
        turn: 2,
        message: batch(ids),
        stop_reason: None,
    }
}

fn dispatched(id: &str) -> Transcript {
    Transcript::ToolDispatched { id: id.into() }
}

fn result(id: &str) -> ToolResult {
    ToolResult {
        id: id.into(),
        content: format!("result for {id}"),
    }
}

#[test]
fn dispatch_leaves_no_material_and_rewind_restores_the_completed_batch_state() {
    let mut log = log();
    log.append_user("where?".into(), None, Voice::Human, None)
        .unwrap();
    let turn = log.context().next_id();
    log.append_assistant(batch(&BATCH), None).unwrap();
    let emitter = log.record_emitter();
    let sessions = log.sessions_root().clone();
    let id = log.id();
    let assert_replay = |live: &Context| {
        let (back, _) = resume(&sessions, id).unwrap();
        assert_eq!(back.state, live.state);
        assert_eq!(wire(&back), wire(live));
        assert_eq!(back.transcript_index(), live.transcript_index());
    };
    let before_dispatch = wire(log.context());
    let rows = log.context().transcript_index();
    assert_eq!(log.context().pending_calls().collect::<Vec<_>>(), BATCH);
    assert_eq!(log.context().in_flight(), None);

    log.begin_tool_call("a".into(), "pwd".into(), "locate".into())
        .unwrap();
    let commit = emitter
        .reader()
        .since(None)
        .unwrap()
        .2
        .last()
        .unwrap()
        .unwrap();
    assert!(
        matches!(commit.records().first.value(), Record::Transcript(Transcript::ToolDispatched { id }) if id == "a")
    );
    assert_eq!(
        log.context().in_flight(),
        Some(commit.records().first.locus())
    );
    assert_eq!(log.context().pending_calls().collect::<Vec<_>>(), BATCH);
    assert_eq!(wire(log.context()), before_dispatch);
    assert_eq!(log.context().transcript_index(), rows);
    assert_eq!(log.context().turn(turn).unwrap().records().len(), 1);
    assert_replay(log.context());
    assert!(matches!(
        log.rewind(turn),
        Err(Uncommitted::Refused(ContextFailure::Mutation { .. }))
    ));

    log.complete_tool_call(result("a"), false).unwrap();
    assert_eq!(log.context().in_flight(), None);
    assert_eq!(
        log.context().pending_calls().collect::<Vec<_>>(),
        BATCH[1..]
    );
    assert_replay(log.context());
    for id in &BATCH[1..] {
        log.answer_call(
            Forensic::Error {
                text: "not dispatched".into(),
            }
            .into(),
            result(id),
        )
        .unwrap();
    }
    assert_eq!(
        log.context().state,
        State::AwaitingAssistantAfterToolResults
    );
    assert_eq!(log.context().pending_calls().next(), None);
    assert_eq!(log.context().in_flight(), None);
    let complete = wire(log.context());
    let bytes = log.context().history_bytes();

    let reply = log.context().next_id();
    log.append_assistant(ChatMessage::assistant("here"), None)
        .unwrap();
    assert_eq!(log.context().state, State::ReadyForUser);
    log.rewind(reply).unwrap();
    assert_eq!(
        log.context().state,
        State::AwaitingAssistantAfterToolResults
    );
    assert_eq!(wire(log.context()), complete);
    assert_eq!(log.context().history_bytes(), bytes);
    assert_replay(log.context());
    log.rewind(turn).unwrap();
    assert_eq!(log.context().state, State::AwaitingAssistantAfterUser);
    assert_eq!(texts(log.context()), ["where?"]);
    assert_replay(log.context());
}

#[test]
fn replay_refuses_invalid_call_sequences_as_foreign_without_touching_the_file() {
    let unexpected = "is foreign protocol data";
    for (case, records, reason) in [
        (
            "empty id",
            vec![batch_turn(&[""])],
            "a tool call has an empty id",
        ),
        (
            "repeated id",
            vec![batch_turn(&["a", "c", "a"])],
            "tool call id \"a\" is repeated",
        ),
        (
            "result out of order",
            vec![batch_turn(&BATCH), Transcript::ToolResult(result("c"))],
            unexpected,
        ),
        (
            "result out of order while dispatched",
            vec![
                batch_turn(&BATCH),
                dispatched("a"),
                Transcript::ToolResult(result("c")),
            ],
            unexpected,
        ),
        (
            "dispatch while dispatched",
            vec![batch_turn(&BATCH), dispatched("a"), dispatched("a")],
            unexpected,
        ),
        (
            "dispatch of a non-front call",
            vec![batch_turn(&BATCH), dispatched("c")],
            unexpected,
        ),
        (
            "result after the last",
            vec![
                batch_turn(&["a"]),
                Transcript::ToolResult(result("a")),
                Transcript::ToolResult(result("a")),
            ],
            unexpected,
        ),
    ] {
        let mut log = log();
        log.append_user("where?".into(), None, Voice::Human, None)
            .unwrap();
        let refused = log.context().log_len() + records.len();
        let emitter = log.record_emitter();
        for record in records {
            drop(emitter.emit(record).unwrap());
        }
        let dir = log.dir();
        let mut bytes = dir.read(RECORD).unwrap();
        let torn = b"{torn";
        dir.append(RECORD).unwrap().write_all(torn).unwrap();
        bytes.extend_from_slice(torn);

        let error = resume(log.sessions_root(), log.id())
            .err()
            .expect(case)
            .to_string();
        assert!(
            error.contains(&format!("refused a foreign record: record {refused} ")),
            "{case}: {error}"
        );
        assert!(error.contains(reason), "{case}: {error}");
        assert_eq!(dir.read(RECORD).unwrap(), bytes, "{case}");
        assert!(dir.stat("record.jsonl.crash").is_none(), "{case}");
    }
}

#[test]
fn a_fork_drops_partial_batches_and_keeps_complete_results_in_order_with_their_times() {
    let mut source = log();
    source
        .append_user("where?".into(), None, Voice::Human, None)
        .unwrap();
    let expected_prompt = wire(source.context());
    let prompt_bytes = source.context().history_bytes();
    let append = |records: &[(u64, Transcript)]| {
        let mut file = source.dir().append(RECORD).unwrap();
        for (at, record) in records {
            let records = [Record::Transcript(record.clone())];
            let body = serde_json::json!({"at_unix_ms": at, "records": records}).to_string();
            writeln!(
                file,
                r#"{{"sum":"{}","commit":{body}}}"#,
                Sum::of(body.as_bytes())
            )
            .unwrap();
        }
    };
    let fork = |id, parent_id, parent: &Context| {
        AgentLog::create(
            source.sessions_root(),
            AgentId::new(id),
            Opening {
                parent: Some(parent_id),
                name: "fork",
                returns: false,
                selected: &Selected::for_test("model"),
                system: "",
                inherited: Some(Inherited {
                    turns: parent.linked(),
                    evictions: parent.evictions(),
                }),
                grants: source.grants().clone(),
            },
        )
        .unwrap()
        .0
    };

    append(&[
        (90, batch_turn(&BATCH)),
        (70, dispatched("a")),
        (40, Transcript::ToolResult(result("a"))),
    ]);
    let (partial, _) = resume(source.sessions_root(), source.id()).unwrap();
    assert_eq!(partial.pending_calls().collect::<Vec<_>>(), BATCH[1..]);
    assert!(partial.history_bytes() > prompt_bytes);
    let child = fork(1, source.id(), &partial);
    let grandchild = fork(3, child.id(), child.context());
    let original = &partial.linked()[1].at;
    for fork in [&child, &grandchild] {
        let context = fork.context();
        assert_eq!(wire(context), expected_prompt);
        assert_eq!(context.history_bytes(), prompt_bytes);
        assert_eq!(context.turn(2).unwrap().bytes, 0);
        assert_eq!(context.pending_calls().next(), None);
        let inherited = &context.linked()[1].at;
        assert_eq!(inherited.source, original.source);
        assert_eq!(inherited.loci, original.loci);
    }

    append(&[
        (80, Transcript::ToolResult(result("c"))),
        (30, Transcript::ToolResult(result("b"))),
    ]);
    let (complete, _) = resume(source.sessions_root(), source.id()).unwrap();
    let child = fork(2, source.id(), &complete);
    let mut expected = vec![ChatMessage::user("where?"), batch(&BATCH)];
    expected.extend(BATCH.map(|id| ChatMessage::from(ToolResponse::new(id, result(id).content))));
    assert_eq!(
        wire(child.context()),
        serde_json::to_vec(&expected).unwrap()
    );
    assert_eq!(child.context().history_bytes(), message_bytes(&expected));
    let seeded = child.context().turn(2).unwrap().records();
    assert_eq!(
        seeded.iter().map(Recorded::at_unix_ms).collect::<Vec<_>>(),
        [90, 40, 80, 30]
    );

    let mut turns = complete.linked();
    turns[1].at.loci.swap(2, 3);
    let offending = turns[1].at.loci[2].seq();
    let path = source.dir().path().join(RECORD);
    assert_eq!(
        refused_seed(&source, turns),
        ContextFailure::InadmissibleInheritedRecord {
            turn: 2u64.into(),
            source: source.id().get().into(),
            record: ral_core::text::quote_native(path.as_os_str()),
            commit: offending.commit().into(),
            index: offending.index().into(),
        }
    );
}

fn refused_seed(source: &AgentLog, turns: Vec<Linked>) -> ContextFailure {
    let mut child = Context::new(AgentId::new(4), source.sessions_root().clone());
    let refusal = step(
        &mut child,
        Transcript::Inherited {
            turns,
            evictions: vec![],
        },
    )
    .unwrap_err();
    assert_eq!(child.log_len(), 0);
    assert_eq!(child.transcript_index(), []);
    let Refusal::ReadBack(cause) = refusal else {
        panic!("expected a seed read-back refusal, got {refusal}");
    };
    cause
}

#[test]
fn an_inherited_resident_pointer_requires_an_opener() {
    let mut source = log();
    source
        .append_user("first".into(), None, Voice::Human, None)
        .unwrap();
    source
        .append_steering("second".into(), Voice::Human, None)
        .unwrap();
    let turns = source.context().linked();

    for loci in [vec![], turns[0].at.loci[1..].to_vec()] {
        let mut turns = turns.clone();
        turns[0].at.loci = loci;
        let cause = refused_seed(&source, turns);
        assert!(matches!(
            cause,
            ContextFailure::MissingInheritedOpener { .. }
        ));
        let message = cause.describe();
        assert!(message.contains("turn 1 cannot be inherited"), "{message}");
        assert!(message.contains("source agent 0"), "{message}");
        assert!(
            message.contains("does not begin with a turn opener"),
            "{message}"
        );
    }
}

#[test]
fn an_inherited_resident_opener_must_match_the_row_id_and_role() {
    let mut source = log();
    rounds(&mut source, 2);
    let turns = source.context().linked();
    let mut wrong_id = turns.clone();
    wrong_id[0].at = turns[2].at.clone();
    let mut wrong_role = turns;
    wrong_role[0].row.role = Role::Assistant;

    for (turns, expected, found) in [
        (wrong_id, "user turn 1", "user turn 3"),
        (wrong_role, "assistant turn 1", "user turn 1"),
    ] {
        let cause = refused_seed(&source, turns);
        assert!(matches!(
            cause,
            ContextFailure::MismatchedInheritedOpener { .. }
        ));
        let message = cause.describe();
        assert!(message.contains("turn 1 cannot be inherited"), "{message}");
        assert!(message.contains("source agent 0"), "{message}");
        assert!(
            message.contains(&format!(
                "expected an opener for {expected}, found one for {found}"
            )),
            "{message}"
        );
    }
}

/// A span is never inverted: neither constructed nor read back so.
#[test]
fn an_inverted_span_is_refused() {
    assert!(Span::new(4, 3).is_err());
    assert_eq!(
        serde_json::from_str::<Span>(r#"{"from":3,"to":4}"#).expect("a span"),
        span(3, 4)
    );
    assert!(serde_json::from_str::<Span>(r#"{"from":4,"to":3}"#).is_err());
}

/// A call-first message still states what it is for: where no prose opened
/// the turn, the declared intent is its label.
#[test]
fn a_call_first_message_takes_its_label_from_the_declared_intent() {
    assert_eq!(
        message_label(&called(Some("sweep the tree"))),
        "sweep the tree"
    );
}

/// Prose keeps precedence, and a call that declared nothing leaves the label
/// exactly as empty as before.
#[test]
fn prose_beats_intent_and_an_undeclared_call_stays_unlabelled() {
    assert_eq!(message_label(&called(None)), "");
    let prose = ChatMessage::assistant("now the write\nsecond line".to_string());
    assert_eq!(message_label(&prose), "now the write");
}

#[test]
fn an_eviction_leaves_an_eviction_over_its_span() {
    let mut context = exchanges(3);
    evict(&mut context, 3, 4, Some("the lexer was a dead end")).expect("a run of closed turns");
    assert_eq!(frontier(&context), [T(1), T(2), R(3, 4), T(5), T(6)]);
    assert_eq!(
        locations(&context)[2..4],
        [(3, under(3, 4)), (4, under(3, 4))]
    );
    let rendered = context.rendered();
    assert_eq!(rendered.len(), 5);
    assert_eq!(rendered[2].role, ChatRole::User);
    let text = rendered[2].content.first_text().unwrap_or_default();
    assert!(text.contains("Turns 3–4 have left your context"), "{text}");
    assert!(
        text.contains("Your note: \"the lexer was a dead end\""),
        "{text}"
    );
    assert!(text.contains("!{range 3 5}"), "{text}");
    let turns: usize = [1, 2, 5, 6]
        .iter()
        .map(|&id| context.turn(id).expect("recorded").bytes)
        .sum();
    assert_eq!(
        context.history_bytes(),
        turns + message_bytes(&rendered[2..3])
    );
}

#[test]
fn a_larger_run_nests_the_eviction() {
    let mut context = exchanges(3);
    evict(&mut context, 3, 4, Some("inner")).expect("a run of closed turns");
    evict(&mut context, 2, 5, Some("outer")).expect("a run covering an eviction whole");
    assert_eq!(frontier(&context), [T(1), R(2, 5), T(6)]);
    let evictions = context.evictions();
    let [inner, outer] = evictions.as_slice() else {
        panic!("two evictions, two evictions")
    };
    assert!(inner.span.within(outer.span), "the evictions are laminar");
    assert_eq!(
        holder(Span::single(3), evictions.iter().map(|r| r.span)),
        Some(span(3, 4))
    );
    assert_eq!(
        index(&context),
        [
            (T(1), Location::Resident),
            (R(2, 5), Location::Resident),
            (T(2), under(2, 5)),
            (R(3, 4), under(2, 5)),
            (T(3), under(3, 4)),
            (T(4), under(3, 4)),
            (T(5), under(2, 5)),
            (T(6), Location::Resident),
        ]
    );
}

#[test]
fn a_run_over_one_eviction_rewrites_its_note() {
    let mut context = exchanges(3);
    evict(&mut context, 3, 4, Some("first thoughts")).expect("a run of closed turns");
    evict(&mut context, 3, 4, Some("second thoughts")).expect("the same span over an eviction");
    assert_eq!(frontier(&context), [T(1), T(2), R(3, 4), T(5), T(6)]);
    let text = &texts(&context)[2];
    assert!(
        text.contains("second thoughts") && !text.contains("first thoughts"),
        "{text}"
    );
    assert_eq!(
        context
            .transcript_index()
            .into_iter()
            .filter(|row| row.kind == ItemKind::Eviction)
            .map(|row| (row.label, row.location))
            .collect::<Vec<_>>(),
        [
            ("second thoughts".to_string(), Location::Resident),
            ("first thoughts".to_string(), under(3, 4)),
        ]
    );
}

#[test]
fn a_run_cutting_an_eviction_is_refused() {
    let mut context = exchanges(3);
    evict(&mut context, 3, 4, Some("held together")).expect("a run of closed turns");
    for (from, to) in [(4, 5), (2, 3)] {
        assert_eq!(
            context.resolve_cut(span(from, to)).unwrap_err(),
            ContextFailure::StraddledEviction {
                requested: span(from, to).into(),
                covering: span(3, 4).into()
            }
        );
    }
}

#[test]
fn a_prompt_may_leave_alone() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    prompt(&mut context, "where is the duplicate flag?");
    call(&mut context, "lexer.rs: none");
    reply(&mut context, "in the parser");
    evict(
        &mut context,
        1,
        1,
        Some("asked where the duplicate flag is"),
    )
    .expect("a prompt may leave under a note");
    assert_eq!(frontier(&context), [R(1, 1), T(2), T(3)]);
    let rendered = context.rendered();
    assert_eq!(rendered[0].role, ChatRole::User);
    let text = rendered[0].content.first_text().unwrap_or_default();
    assert!(
        text.starts_with("[EXARCH // Turn 1 has left your context."),
        "{text}"
    );
}

/// Old turns under a note, then the live prompt and its two answers.
fn under_a_note() -> Context {
    let mut turns: Vec<Turn> = (1..=40)
        .map(|id| there(id, span(1, 40), Role::Assistant, "", 10))
        .collect();
    turns.extend([
        material_here(41, Role::User, 100),
        material_here(42, Role::Assistant, 100),
        material_here(43, Role::Assistant, 50),
    ]);
    context(turns, vec![eviction(1, 40, Some("read the lexer"))])
}

#[test]
fn plan_eviction_is_a_prefix_over_the_frontier() {
    let context = under_a_note();
    assert_eq!(context.current_prompt(), Some(41));
    assert_eq!(
        context.plan_forced_eviction(200),
        Some(span(1, 41)),
        "the live prompt is charged and taken"
    );
    assert_eq!(
        context.plan_forced_eviction(0),
        Some(span(1, 42)),
        "never the newest"
    );
    assert_eq!(context.plan_forced_eviction(1000), None);
    context
        .resolve_cut(span(41, 41))
        .expect("the model may evict the live prompt");
}

/// A prefix that is one eviction alone would rewrite it with no note, saving
/// nothing: no plan.
#[test]
fn a_lone_eviction_is_never_planned() {
    let context = under_a_note();
    assert_eq!(context.plan_forced_eviction(249), Some(span(1, 41)));
    assert_eq!(
        context.plan_forced_eviction(250),
        None,
        "only the eviction overflows"
    );
}

/// Pressure at the next boundary finds only the harness's own eviction old
/// enough to shed, and appends no second one.
#[test]
fn a_forced_eviction_never_rewrites_its_own_eviction() {
    let mut context = exchanges(2);
    assert_eq!(context.plan_forced_eviction(0), Some(span(1, 3)));
    evict(&mut context, 1, 3, None).expect("a forced eviction");
    assert_eq!(frontier(&context), [R(1, 3), T(4)]);
    assert_eq!(context.plan_forced_eviction(0), None);
    assert_eq!(context.evictions().len(), 1);
}

/// A withdrawal is by id, keeps every row and eviction, leaves no eviction
/// standing for what it took, and mints no id twice; its anchor starts an
/// item.
#[test]
fn rewind_withdraws_by_id_and_refuses_an_anchor_inside_an_eviction() {
    let mut context = context(
        vec![
            there(1, span(1, 2), Role::User, "one", 10),
            there(2, span(1, 2), Role::Assistant, "", 10),
            here(3, Role::User, "three", 10),
            here(4, Role::Assistant, "", 10),
            there(5, span(5, 6), Role::User, "five", 10),
            there(6, span(5, 6), Role::Assistant, "", 10),
        ],
        vec![eviction(1, 2, Some("first")), eviction(5, 6, None)],
    );
    assert_eq!(
        context.rewindable(9).unwrap_err(),
        super::not_recorded_refusal_turn(9, Some(6))
    );
    assert_eq!(
        context.rewindable(6).unwrap_err(),
        ContextFailure::StraddledEviction {
            requested: span(6, 6).into(),
            covering: span(5, 6).into()
        }
    );
    assert!(matches!(
        step(&mut context, Transcript::Rewound { anchor: 2 }),
        Err(Refusal::Foreign { reason, .. }) if reason.contains("inside the eviction over turns 1–2")
    ));
    step(&mut context, Transcript::Rewound { anchor: 5 }).expect("an eviction's first turn");
    assert_eq!(
        index(&context),
        [
            (R(1, 2), Location::Resident),
            (T(1), under(1, 2)),
            (T(2), under(1, 2)),
            (T(3), Location::Resident),
            (T(4), Location::Resident),
            (R(5, 6), Location::Withdrawn),
            (T(5), Location::Withdrawn),
            (T(6), Location::Withdrawn),
        ]
    );
    assert_eq!(frontier(&context), [R(1, 2), T(3), T(4)]);
    assert_eq!(context.evictions().len(), 2, "evictions are never dropped");
    assert_eq!(context.next_id(), 7, "ids stay monotone");
    assert!(context.is_ready());
    assert!(context.token_measure_is_stale(0));
    assert_eq!(
        context.rewindable(6).unwrap_err(),
        ContextFailure::Withdrawn {
            turn: 6u64.into(),
            evidence: WithdrawalEvidence::EarliestRetained(1u64.into())
        }
    );
    context
        .rewindable(1)
        .expect("an evicted anchor starting an eviction may be rewound to");

    step(&mut context, Transcript::Rewound { anchor: 1 }).expect("an evicted anchor");
    assert!(
        index(&context)
            .iter()
            .all(|(_, location)| *location == Location::Withdrawn)
    );
    assert_eq!(context.rendered().len(), 0, "not even an eviction stands");
    assert_eq!(context.next_id(), 7);
    assert_eq!(
        context.rewindable(1).unwrap_err(),
        ContextFailure::Withdrawn {
            turn: 1u64.into(),
            evidence: WithdrawalEvidence::NothingRetained
        }
    );
    for (anchor, said) in [(1, "already withdrawn"), (9, "never recorded")] {
        assert!(
            matches!(
                step(&mut context, Transcript::Rewound { anchor }),
                Err(Refusal::Foreign { reason, .. }) if reason.contains(said)
            ),
            "a rewind to turn {anchor} is foreign"
        );
    }
}

#[test]
fn a_span_may_cover_a_withdrawn_run() {
    let mut context = exchanges(3);
    step(&mut context, Transcript::Rewound { anchor: 4 }).expect("a rewind at rest");
    reply(&mut context, "reply 3, again");
    prompt(&mut context, "prompt 8");
    assert_eq!(
        context.plan_forced_eviction(0),
        Some(span(1, 7)),
        "the harness's prefix spans the withdrawn run"
    );
    evict(&mut context, 1, 7, Some("the first attempt")).expect("a span over a withdrawn run");
    assert_eq!(frontier(&context), [R(1, 7), T(8)]);
    assert_eq!(locations(&context)[4], (5, Location::Withdrawn));
}

#[test]
fn an_inherited_table_keeps_evictions() {
    let mut parent = log();
    rounds(&mut parent, 3);
    cut(&mut parent, 3, 4, Some("inner"));
    cut(&mut parent, 2, 5, Some("outer"));
    let Inherited { turns, evictions } = parent.inherited_context();
    assert_eq!(
        turns
            .iter()
            .map(|linked| (linked.row.id, linked.row.location))
            .collect::<Vec<_>>(),
        [
            (1, Location::Resident),
            (2, under(2, 5)),
            (3, under(3, 4)),
            (4, under(3, 4)),
            (5, under(2, 5)),
            (6, Location::Resident),
        ]
    );
    let link = |turns, evictions| Transcript::Inherited { turns, evictions };
    let child = || Context::new(AgentId::new(1), parent.sessions_root().clone());

    let mut inherited = child();
    step(&mut inherited, link(turns.clone(), evictions.clone())).expect("the parent's own link");
    assert_eq!(wire(&inherited), wire(parent.context()));
    let located = |context: &Context| {
        context
            .transcript_index()
            .into_iter()
            .map(|row| (row.span, row.location))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        located(&inherited),
        located(parent.context()),
        "every eviction keeps its residency across the link"
    );

    let crossed = [evictions.clone(), vec![eviction(4, 6, Some("across"))]].concat();
    assert!(matches!(
        step(&mut child(), link(turns.clone(), crossed)),
        Err(Refusal::Foreign { reason, .. }) if reason.contains("no sequence of evictions leaves")
    ));
    let mut contradicted = turns;
    contradicted[2].row.location = under(2, 5);
    assert!(matches!(
        step(&mut child(), link(contradicted, evictions)),
        Err(Refusal::Foreign { reason, .. }) if reason.contains("its evictions contradict")
    ));
}

#[test]
fn fold_equals_memo_across_nested_evictions() {
    let mut live = log();
    rounds(&mut live, 4);
    cut(&mut live, 3, 4, Some("inner"));
    cut(&mut live, 2, 5, Some("outer"));
    cut(&mut live, 1, 6, None);
    rounds(&mut live, 1);
    let (memo, _) = resume(live.sessions_root(), live.id()).expect("replay");
    assert_eq!(wire(&memo), wire(live.context()));
    assert_eq!(memo.history_bytes(), live.context().history_bytes());
    assert_eq!(memo.transcript_index(), live.context().transcript_index());
}

#[test]
fn the_eviction_text_is_a_function_of_the_record() {
    let record = eviction(3, 4, Some("the lexer was a dead end"));
    let rendered = |bytes: usize, label: &str| {
        texts(&context(
            vec![
                there(3, span(3, 4), Role::User, label, bytes),
                there(4, span(3, 4), Role::Assistant, label, bytes),
            ],
            vec![record.clone()],
        ))
    };
    assert_eq!(rendered(10, "one"), rendered(90_000, "another"));
    assert_eq!(rendered(10, "one"), [render_eviction(&record)]);
}

#[test]
fn grep_finds_a_note_and_names_its_span() {
    let mut log = log();
    rounds(&mut log, 4);
    cut(&mut log, 3, 4, Some("the parser holds the duplicate flag"));
    cut(&mut log, 5, 6, None);
    let hits = |pattern: &str, turns: Option<&[u64]>| {
        log.context()
            .grep_transcript(&regex(pattern), turns)
            .expect("a legal search")
            .hits
    };
    let noted = |hits: Vec<GrepHit>| {
        hits.into_iter()
            .filter(|hit| hit.kind == ItemKind::Eviction)
            .map(|hit| (hit.span.from(), hit.span.to(), hit.line, hit.text))
            .collect::<Vec<_>>()
    };
    let note = || vec![(3, 4, 1, "the parser holds the duplicate flag".to_string())];
    assert_eq!(noted(hits("parser", None)), note());
    assert_eq!(hits("parser", None).len(), 1, "no turn says parser");
    assert_eq!(noted(hits("parser", Some(&[3, 4]))), note());
    assert_eq!(hits("parser", Some(&[3])), Vec::<GrepHit>::new());
    assert_eq!(
        noted(hits(".", None)),
        note(),
        "a forced eviction's eviction has no note to search"
    );
}

/// The prompt a turn belongs to is read off role and order.
#[test]
fn a_prompt_is_read_off_role_and_order() {
    let context = context(
        vec![
            here(1, Role::User, "one", 10),
            here(2, Role::Assistant, "", 10),
            here(3, Role::Assistant, "", 10),
            here(4, Role::User, "four", 10),
            here(5, Role::Assistant, "", 10),
            here(6, Role::User, "six", 10),
        ],
        Vec::new(),
    );
    assert_eq!(
        (1..=6).map(|id| context.prompt_of(id)).collect::<Vec<_>>(),
        vec![Some(1), Some(1), Some(1), Some(4), Some(4), Some(6)]
    );
    assert_eq!(context.prompt_of(9), None, "turn 9 is not recorded");
    assert_eq!(context.current_prompt(), Some(6));
    assert_eq!(context.current_turn(), Some(6));
}

/// An imported message opens a fresh turn in its own voice: the message is
/// the one datum that says whose it was.
#[test]
fn an_import_opens_a_turn_in_its_messages_voice() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    step(
        &mut context,
        Transcript::Import {
            turn: 1,
            message: ChatMessage::user("the parent's prompt"),
        },
    )
    .expect("an import at a ready boundary");
    step(
        &mut context,
        Transcript::Import {
            turn: 2,
            message: ChatMessage::assistant("the parent's answer"),
        },
    )
    .expect("an import at a ready boundary");
    assert_eq!(
        context
            .transcript_index()
            .iter()
            .map(|row| (row.span.from(), row.role, row.kind))
            .collect::<Vec<_>>(),
        vec![
            (1, Role::User, ItemKind::Turn(TurnKind::Import)),
            (2, Role::Assistant, ItemKind::Turn(TurnKind::Import)),
        ]
    );
    assert_eq!(context.current_prompt(), Some(1));
    assert_eq!(context.current_turn(), Some(2));
}

/// The one turn no eviction takes is the one being written.
#[test]
fn a_cut_refuses_the_unclosed_turn() {
    let mut context = context(
        vec![
            here(1, Role::User, "one", 10),
            here(2, Role::Assistant, "", 10),
        ],
        Vec::new(),
    );
    context.state = State::AwaitingAssistantAfterUser;
    assert_eq!(
        context.resolve_cut(span(2, 2)).unwrap_err(),
        ContextFailure::CurrentlyWritten(2u64.into())
    );
    assert_eq!(
        context.resolve_cut(span(9, 9)).unwrap_err(),
        super::not_recorded_refusal_turn(9, Some(2))
    );
}

/// A detour inside the work in hand: the good work stands, the detour
/// leaves under one eviction, and the turn in hand is untouched.
#[test]
fn a_cut_inside_the_work_in_hand_leaves_one_eviction() {
    let mut context = context(
        vec![
            here(30, Role::User, "fix the parser", 10),
            here(31, Role::Assistant, "", 10),
            here(32, Role::Assistant, "", 10),
            here(33, Role::Assistant, "", 10),
            here(34, Role::Assistant, "", 20 * 1024),
            here(35, Role::Assistant, "", 20 * 1024),
            here(36, Role::Assistant, "", 20 * 1024),
            here(37, Role::Assistant, "", 10),
        ],
        Vec::new(),
    );
    context.state = State::AwaitingAssistantAfterUser;
    evict(&mut context, 34, 36, Some("that read was a dead end")).expect("a legal cut");
    assert_eq!(
        frontier(&context),
        [T(30), T(31), T(32), T(33), R(34, 36), T(37)]
    );
}

/// Two evictions with a resident turn between them render two messages, each
/// at its own place, and both weigh and count.
#[test]
fn two_evictions_stand_in_place_and_weigh_and_count() {
    let context = context(
        vec![
            here(1, Role::User, "one", 10),
            there(2, span(2, 2), Role::Assistant, "", 4 * 1024),
            here(3, Role::User, "three", 10),
            there(4, span(4, 4), Role::Assistant, "", 8 * 1024),
            here(5, Role::User, "five", 10),
        ],
        vec![eviction(2, 2, None), eviction(4, 4, None)],
    );
    assert_eq!(frontier(&context), [T(1), R(2, 2), T(3), R(4, 4), T(5)]);
    assert_eq!(
        context.event_count(),
        2,
        "no resident turn holds a record here, so the count is the two evictions"
    );
    let rendered = context.rendered();
    assert_eq!(
        rendered.len(),
        2,
        "the resident turns hold no records, so only the evictions render"
    );
    assert_eq!(
        context.history_bytes(),
        message_bytes(&rendered) + 30,
        "each eviction weighs beside the resident turns' own bytes"
    );
}

/// A cut at a ready boundary may take the whole context, and the eviction
/// then stands alone.
#[test]
fn a_cut_may_take_the_whole_context() {
    let mut context = context(
        vec![
            here(1, Role::User, "one", 10),
            here(2, Role::Assistant, "", 10),
            here(3, Role::User, "three", 10),
        ],
        Vec::new(),
    );
    evict(&mut context, 1, 3, None).expect("a cut at rest");
    assert_eq!(frontier(&context), [R(1, 3)]);
    assert_eq!(context.rendered().len(), 1, "the eviction stands alone");
}

/// A clear withdraws every turn, keeps the system prompt, and waits for the
/// batch in flight.
#[test]
fn a_clear_withdraws_every_turn_and_keeps_the_system_prompt() {
    let mut context = context(
        vec![
            there(1, span(1, 1), Role::User, "one", 10),
            here(2, Role::Assistant, "", 10),
            here(3, Role::User, "three", 10),
        ],
        vec![eviction(1, 1, None)],
    );
    step(
        &mut context,
        Transcript::System {
            text: "be brief".into(),
        },
    )
    .expect("a system prompt");
    context.state = State::AwaitingToolResults {
        pending: ["call".into()].into(),
        dispatched: None,
    };
    assert!(
        matches!(
            step(&mut context, Transcript::Cleared),
            Err(Refusal::Foreign { .. })
        ),
        "a clear is refused mid-batch"
    );
    context.state = State::default();
    step(&mut context, Transcript::Cleared).expect("a clear at rest");
    assert!(
        index(&context)
            .iter()
            .all(|(_, location)| *location == Location::Withdrawn)
    );
    assert_eq!(&**context.system(), "be brief");
    assert_eq!(context.state, State::default());
    assert_eq!(context.rendered().len(), 0);
    assert_eq!(context.next_id(), 4);
}

/// `System` is folded, and neither opens a turn nor moves the automaton.
#[test]
fn a_system_prompt_is_folded_and_sequencing_neutral() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    assert_eq!(&**context.system(), "");
    context.state = State::AwaitingToolResults {
        pending: ["call".into()].into(),
        dispatched: None,
    };
    step(
        &mut context,
        Transcript::System {
            text: "first".into(),
        },
    )
    .expect("mid-batch");
    step(
        &mut context,
        Transcript::System {
            text: "second".into(),
        },
    )
    .expect("a later prompt");
    assert_eq!(&**context.system(), "second");
    assert_eq!(context.transcript_index(), Vec::<SpanRow>::new());
    assert_eq!(
        context.state,
        State::AwaitingToolResults {
            pending: ["call".into()].into(),
            dispatched: None,
        }
    );
    assert_eq!(
        context.rendered().len(),
        0,
        "the prompt travels beside the transcript"
    );
}

/// A stale import is refused; a fresh one opens a turn under its own id.
#[test]
fn an_import_must_be_fresh() {
    let mut context = context(
        vec![
            here(1, Role::User, "one", 10),
            here(2, Role::Assistant, "", 10),
        ],
        Vec::new(),
    );
    assert!(matches!(
        step(&mut context, Transcript::Import { turn: 2, message: ChatMessage::user("again") }),
        Err(Refusal::Foreign { reason, .. }) if reason.contains("moved past")
    ));
    step(
        &mut context,
        Transcript::Import {
            turn: 3,
            message: ChatMessage::user("fresh"),
        },
    )
    .expect("a fresh import");
    assert_eq!(context.current_turn(), Some(3));
}

/// A link whose parent's file will not read back is refused as unreadable,
/// by the file's name, and leaves the structure as it was.
#[test]
fn an_unreadable_parent_refuses_the_link_and_changes_nothing() {
    let source = AgentId::new(7);
    let sessions = OwnDir::for_test("unreadable-parent").expect("a test directory");
    let mut context = Context::new(AgentId::new(0), sessions.clone());
    let link = Transcript::Inherited {
        turns: vec![Linked {
            row: TurnRow {
                id: 1,
                role: Role::User,
                kind: TurnKind::Inherited,
                label: "one".into(),
                bytes: 10,
                location: Location::Resident,
            },
            at: Pointer {
                source,
                loci: vec![Locus::placeholder(Seq::new(1, 0))],
            },
        }],
        evictions: Vec::new(),
    };
    let Err(Refusal::ReadBack(error)) = Context::step(
        &mut context,
        Recorded::new(
            Locus::placeholder(Seq::new(1, 0)),
            0,
            Record::Transcript(link),
        ),
    ) else {
        panic!("a missing parent file is unreadable")
    };
    let named = sessions.path().join(source.to_string()).join(RECORD);
    assert!(
        matches!(
            &error,
            ContextFailure::ReadBack {
                turn,
                source: actual_source,
                record,
                cause: crate::failure::RecordReadFailure::Io(_),
            } if *turn == 1u64.into()
                && *actual_source == source.get().into()
                && *record == ral_core::text::quote_native(named.as_os_str())
        ),
        "{error:?}"
    );
    assert_eq!(context.log_len(), 0);
    assert_eq!(context.transcript_index(), Vec::<SpanRow>::new());
}

#[test]
fn the_read_free_live_fold_rejects_inheritance_without_touching_an_ancestor() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    let protocol = Transcript::Inherited {
        turns: vec![Linked {
            row: TurnRow {
                id: 1,
                role: Role::User,
                kind: TurnKind::Inherited,
                label: "ancestor".into(),
                bytes: 10,
                location: Location::Resident,
            },
            at: Pointer {
                source: AgentId::new(u64::MAX),
                loci: vec![Locus::placeholder(Seq::new(1, 0))],
            },
        }],
        evictions: Vec::new(),
    };
    let failure = context
        .step_live(Recorded::new(
            Locus::placeholder(Seq::new(1, 0)),
            0,
            protocol,
        ))
        .unwrap_err();
    assert!(matches!(
        *failure.record,
        Record::Transcript(Transcript::Inherited { .. })
    ));
    assert_eq!(context.log_len(), 0);
    assert_eq!(context.transcript_index(), Vec::<SpanRow>::new());
    assert_eq!(context.state, State::ReadyForUser);
}

#[test]
fn a_preface_reaches_the_model_wrapped_ahead_of_the_human_text_and_never_the_label() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    let turn = context.next_id();
    step(
        &mut context,
        Transcript::UserPrompt {
            turn,
            text: "hello".into(),
            voice: Voice::Human,
            preface: Some("the folders changed".into()),
        },
    )
    .expect("a prompt at rest");
    assert_eq!(
        texts(&context),
        [format!("{}\n\nhello", wrap_reminder("the folders changed"))]
    );
    assert_eq!(
        context
            .transcript_index()
            .into_iter()
            .map(|row| row.label)
            .collect::<Vec<_>>(),
        ["hello"]
    );
}
