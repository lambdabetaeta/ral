use super::render::render_eviction;
use super::table::holder;
use super::*;
use crate::failure::{ContextFailure, WithdrawalEvidence};
use crate::record::{
    AgentId, AppendError, Appended, Authored, Commit, ControlState, Decision, Forensic, GrepHit,
    Line, Lineage, LocalRow, LocalTranscript, Log, NonEmpty, Presentation, RECORD, Record, Refusal,
    Selected, Seq, Started, ToolResult, Voice, commit_line, completion, fixture_dir,
    fold_transcripts, recover::scan, tests::assert_sealed_refusal,
};
use ral_core::own::TestDir;
use ral_core::path::Visibility;
use ral_core::protocol::RecordedGrants;
use regex::Regex;
use std::collections::BTreeMap;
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
                AgentId::new(0),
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
        .step_transcript(
            Recorded::new(AgentId::new(0), Locus::placeholder(seq), 0, protocol),
            None,
        )
        .map_err(|reason| Refusal::at(seq, reason))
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

/// A log on disk and the folds of its agents.
struct Run {
    log: Log,
    states: BTreeMap<AgentId, ControlState>,
    dir: TestDir,
}

/// The founding agent of a [`Run`], for what reads records back through their
/// pointers.
struct Session {
    run: Run,
    context: Context,
}

impl Run {
    fn append(
        &mut self,
        line: Line,
        context: Option<&mut Context>,
    ) -> Result<Appended, AppendError> {
        let mut held: Vec<_> = self
            .states
            .iter_mut()
            .map(|(&id, state)| (id, state))
            .collect();
        let mut appended = self.log.append(line, &mut held, context, 0)?;
        if let Some(state) = appended.born.take() {
            let born = appended.commits.last().expect("a birth shows rows").agent();
            drop(self.states.insert(born, state));
        }
        Ok(appended)
    }

    /// A child of `actor`, inheriting its context.
    fn fork(&mut self, actor: &Context, child: u64) -> Context {
        let id = AgentId::new(child);
        let started = Started {
            lineage: Lineage::Helper {
                parent: actor.agent(),
            },
            name: format!("child-{child}"),
            selected: Selected::for_test("model"),
            grants: RecordedGrants::default(),
        };
        let spawn = Decision::Spawn {
            child: id,
            started,
            task: "task".into(),
            inherited: Some(inherited(actor)),
            system: String::new(),
            rows: vec![
                Forensic::HarnessResult {
                    text: "spawned in test".into(),
                }
                .into(),
            ],
        };
        let birth = self
            .append(Line::Decision(spawn), Some(&mut actor.clone()))
            .unwrap()
            .commits
            .into_iter()
            .find(|commit| commit.agent() == id)
            .expect("a birth slice");
        let mut context = Context::new(id, actor.run_dir().clone());
        fold_transcripts(&mut context, birth.records(), Some(actor.fork_seeds())).unwrap();
        context
    }
}

fn inherited(context: &Context) -> crate::record::Inherited {
    crate::record::Inherited {
        turns: context.linked(),
        evictions: context.evictions(),
    }
}

impl Session {
    fn line(&mut self, rows: NonEmpty<Authored>) {
        let line = Line::Local {
            agent: self.context.agent(),
            rows: rows.map(LocalRow::Authored),
        };
        drop(self.run.append(line, Some(&mut self.context)).unwrap());
    }

    fn write(&mut self, row: LocalTranscript) {
        self.line(NonEmpty::one(row.into()));
    }

    fn last_commit(&self) -> Commit {
        self.run
            .log
            .since(self.context.agent(), None, 0, None)
            .unwrap()
            .filter_map(|step| step.unwrap().1)
            .last()
            .expect("the agent has a slice")
    }

    fn append_user(&mut self, text: &str) {
        self.write(LocalTranscript::UserPrompt {
            turn: self.context.next_id(),
            text: text.into(),
            voice: Voice::Human,
            preface: None,
        });
    }

    fn append_steering(&mut self, text: &str) {
        self.write(LocalTranscript::Steering {
            text: text.into(),
            voice: Voice::Human,
            preface: None,
        });
    }

    fn append_assistant(&mut self, message: ChatMessage) {
        self.write(LocalTranscript::AssistantMessage {
            turn: self.context.next_id(),
            message,
            stop_reason: None,
        });
    }

    fn rewind(&mut self, anchor: u64) {
        self.write(LocalTranscript::Rewound { anchor });
    }

    fn dispatch(&mut self, id: &str) {
        self.write(dispatched(id));
    }

    fn complete_tool_call(&mut self, result: ToolResult) {
        let dispatch = self.context.in_flight().expect("a dispatched call");
        self.line(completion(dispatch, result, false));
    }

    fn answer_call(&mut self, shown: Presentation, result: ToolResult) {
        self.line(NonEmpty {
            first: shown.into(),
            rest: vec![LocalTranscript::ToolResult(result).into()],
        });
    }
}

fn log() -> Session {
    let dir = OwnDir::for_test("context-log").expect("a test directory");
    let mut run = Run {
        log: Log::founding(&dir),
        states: BTreeMap::new(),
        dir,
    };
    let found = Decision::Found {
        started: Started {
            lineage: Lineage::Found { resumable: true },
            name: "test".into(),
            selected: Selected::for_test("model"),
            grants: RecordedGrants::default(),
        },
        system: String::new(),
    };
    let founding = run.append(Line::Decision(found), None).unwrap();
    let mut context = Context::new(AgentId::new(0), OwnDir::clone(&run.dir));
    fold_transcripts(&mut context, founding.commits[0].records(), None).unwrap();
    Session { run, context }
}

fn cut(log: &mut Session, from: u64, to: u64, note: Option<&str>) {
    log.write(LocalTranscript::Evicted(eviction(from, to, note)));
}

fn rounds(log: &mut Session, n: u64) {
    for k in 1..=n {
        log.append_user(&format!("prompt {k}"));
        log.append_assistant(ChatMessage::assistant(format!("reply {k}")));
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

fn batch_turn(ids: &[&str]) -> LocalTranscript {
    LocalTranscript::AssistantMessage {
        turn: 2,
        message: batch(ids),
        stop_reason: None,
    }
}

fn dispatched(id: &str) -> LocalTranscript {
    LocalTranscript::ToolDispatched { id: id.into() }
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
    log.append_user("where?");
    let turn = log.context.next_id();
    log.append_assistant(batch(&BATCH));
    let dir = log.context.run_dir().clone();
    let id = log.context.agent();
    let assert_replay = |live: &Context| {
        let back = scanned(&dir, id);
        assert_eq!(back.state, live.state);
        assert_eq!(wire(&back), wire(live));
        assert_eq!(back.transcript_index(), live.transcript_index());
    };
    let before_dispatch = wire(&log.context);
    let rows = log.context.transcript_index();
    assert_eq!(log.context.pending_calls().collect::<Vec<_>>(), BATCH);
    assert_eq!(log.context.in_flight(), None);

    log.dispatch("a");
    let commit = log.last_commit();
    assert!(
        matches!(commit.records().first.value(), Record::Transcript(Transcript::ToolDispatched { id }) if id == "a")
    );
    assert_eq!(
        log.context.in_flight(),
        Some(commit.records().first.locus())
    );
    assert_eq!(log.context.pending_calls().collect::<Vec<_>>(), BATCH);
    assert_eq!(wire(&log.context), before_dispatch);
    assert_eq!(log.context.transcript_index(), rows);
    assert_eq!(log.context.turn(turn).unwrap().records().len(), 1);
    assert_replay(&log.context);
    assert!(matches!(
        log.context.rewindable(turn),
        Err(ContextFailure::Mutation { .. })
    ));

    log.complete_tool_call(result("a"));
    assert_eq!(log.context.in_flight(), None);
    assert_eq!(log.context.pending_calls().collect::<Vec<_>>(), BATCH[1..]);
    assert_replay(&log.context);
    for id in &BATCH[1..] {
        log.answer_call(
            Forensic::Error {
                text: "not dispatched".into(),
            }
            .into(),
            result(id),
        );
    }
    assert_eq!(log.context.state, State::AwaitingAssistantAfterToolResults);
    assert_eq!(log.context.pending_calls().next(), None);
    assert_eq!(log.context.in_flight(), None);
    let complete = wire(&log.context);
    let bytes = log.context.history_bytes();

    let reply = log.context.next_id();
    log.append_assistant(ChatMessage::assistant("here"));
    assert_eq!(log.context.state, State::ReadyForUser);
    log.rewind(reply);
    assert_eq!(log.context.state, State::AwaitingAssistantAfterToolResults);
    assert_eq!(wire(&log.context), complete);
    assert_eq!(log.context.history_bytes(), bytes);
    assert_replay(&log.context);
    log.rewind(turn);
    assert_eq!(log.context.state, State::AwaitingAssistantAfterUser);
    assert_eq!(texts(&log.context), ["where?"]);
    assert_replay(&log.context);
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
            vec![batch_turn(&BATCH), LocalTranscript::ToolResult(result("c"))],
            unexpected,
        ),
        (
            "result out of order while dispatched",
            vec![
                batch_turn(&BATCH),
                dispatched("a"),
                LocalTranscript::ToolResult(result("c")),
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
                LocalTranscript::ToolResult(result("a")),
                LocalTranscript::ToolResult(result("a")),
            ],
            unexpected,
        ),
    ] {
        let mut log = log();
        log.append_user("where?");
        let dir = log.context.run_dir();
        for record in records {
            let mut file = dir.append(RECORD).unwrap();
            let line = Line::Local {
                agent: log.context.agent(),
                rows: NonEmpty::one(LocalRow::Authored(record.into())),
            };
            file.write_all(&commit_line(&line)).unwrap();
            file.write_all(b"\n").unwrap();
        }
        let mut bytes = dir.read(RECORD).unwrap();
        let torn = b"{torn";
        dir.append(RECORD).unwrap().write_all(torn).unwrap();
        bytes.extend_from_slice(torn);

        let error = scan(dir.open_update(RECORD).unwrap(), dir)
            .err()
            .expect(case)
            .to_string();
        assert!(error.contains("refused line"), "{case}: {error}");
        assert!(error.contains(reason), "{case}: {error}");
        assert_eq!(dir.read(RECORD).unwrap(), bytes, "{case}");
        assert!(dir.stat("record.jsonl.crash").is_none(), "{case}");
    }
}

#[test]
fn a_fork_drops_partial_batches_and_keeps_complete_results_in_order_with_their_times() {
    let mut source = log();
    source.append_user("where?");
    let expected_prompt = wire(&source.context);
    let prompt_bytes = source.context.history_bytes();
    source.append_assistant(batch(&BATCH));
    source.dispatch("a");
    source.complete_tool_call(result("a"));
    let child = source.run.fork(&source.context, 1);
    let grandchild = source.run.fork(&child, 3);
    let original = &source.context.linked()[1].at;
    for context in [&child, &grandchild] {
        assert_eq!(wire(context), expected_prompt);
        assert_eq!(context.history_bytes(), prompt_bytes);
        assert_eq!(context.turn(2).unwrap().bytes, 0);
        assert_eq!(context.pending_calls().next(), None);
        assert_eq!(&context.linked()[1].at, original);
    }

    for id in &BATCH[1..] {
        source.answer_call(Forensic::Cancelled.into(), result(id));
    }
    let child = source.run.fork(&source.context, 2);
    let complete = &source.context;
    assert_eq!(wire(&child), wire(complete));
    assert_eq!(child.history_bytes(), complete.history_bytes());
    let times = |ctx: &Context| {
        ctx.turn(2)
            .unwrap()
            .records()
            .iter()
            .map(Recorded::at_unix_ms)
            .collect::<Vec<_>>()
    };
    assert_eq!(times(&child), times(complete));

    let mut turns = complete.linked();
    turns[1].at.loci.swap(2, 3);
    refuses_link(&source, turns);
}

/// The run of `source`, extended by a spawn that inherits `turns` in place of
/// the actor's own linked rows, is refused.
fn refuses_link(source: &Session, turns: Vec<Linked>) {
    let line = Line::Decision(Decision::Spawn {
        child: AgentId::new(9),
        started: Started {
            lineage: Lineage::Helper {
                parent: source.context.agent(),
            },
            name: "forger".into(),
            selected: Selected::for_test("model"),
            grants: RecordedGrants::default(),
        },
        task: "task".into(),
        inherited: Some(crate::record::Inherited {
            turns,
            evictions: source.context.evictions(),
        }),
        system: String::new(),
        rows: Vec::new(),
    });
    let image = fixture_dir();
    drop(
        image
            .publish(
                RECORD,
                &source.run.dir.read(RECORD).unwrap(),
                Visibility::Private,
            )
            .unwrap(),
    );
    assert_sealed_refusal(&image, 0, &line, "exact snapshot");
}

fn scanned(dir: &OwnDir, id: AgentId) -> Context {
    scan(dir.open_update(RECORD).unwrap(), dir)
        .unwrap()
        .agents
        .remove(&id)
        .unwrap()
        .context
        .unwrap()
}

#[test]
fn an_inherited_resident_pointer_must_open_as_its_row() {
    let mut source = log();
    source.append_user("first prompt");
    for text in ["first addition", "second addition"] {
        source.append_steering(text);
    }
    source.append_assistant(ChatMessage::assistant("first reply"));
    rounds(&mut source, 1);
    let turns = source.context.linked();
    let mut headless = turns.clone();
    drop(headless[0].at.loci.remove(0));
    let mut permuted = turns.clone();
    permuted[0].at.loci.swap(1, 2);
    let mut wrong_id = turns.clone();
    wrong_id[0].at = turns[2].at.clone();
    let mut wrong_role = turns.clone();
    wrong_role[0].row.role = Role::Assistant;
    let mut pointless = turns;
    pointless[0].at.loci.clear();

    for turns in [headless, permuted, wrong_id, wrong_role, pointless] {
        refuses_link(&source, turns);
    }

    let mut wrong_source = source.context.linked();
    wrong_source[0].at.source = AgentId::new(42);
    refuses_link(&source, wrong_source.clone());
    let mut departed = there(1, span(1, 1), Role::User, "one", 10);
    departed.body = Body::Evicted {
        at: wrong_source[0].at.clone(),
        under: span(1, 1),
    };
    let reader = Context {
        table: Table::seeded(
            AgentId::new(0),
            source.context.run_dir().clone(),
            vec![departed],
            vec![eviction(1, 1, None)],
        ),
        ..Context::new(AgentId::new(0), source.context.run_dir().clone())
    };
    let refusal = reader.read_transcript(&[1]).unwrap_err();
    assert!(matches!(refusal, ContextFailure::ReadBack {
        cause: crate::failure::RecordReadFailure::LocusAgentMismatch { expected, found }, ..
    } if expected == 42u64.into() && found == source.context.agent().get().into()));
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
        Err(Refusal { reason, .. }) if reason.contains("turn 2 cuts the eviction over turns 1–2")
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
    for (anchor, said) in [
        (1, "already rewound or cleared away"),
        (9, "turn 9 is not recorded"),
    ] {
        assert!(
            matches!(
                step(&mut context, Transcript::Rewound { anchor }),
                Err(Refusal { reason, .. }) if reason.contains(said)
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
    let child = parent.run.fork(&parent.context, 1);
    assert_eq!(wire(&child), wire(&parent.context));
    let located = |context: &Context| {
        context
            .transcript_index()
            .into_iter()
            .map(|row| (row.span, row.location))
            .collect::<Vec<_>>()
    };
    assert_eq!(located(&child), located(&parent.context));
    let back = scanned(&parent.run.dir, child.agent());
    assert_eq!(back.linked(), child.linked());
    assert_eq!(back.evictions(), child.evictions());
}

#[test]
fn live_and_scan_refuse_forged_inheritance_of_departed_turns() {
    let forgeries: [fn(&mut crate::record::Inherited); 3] = [
        |link| link.evictions.push(eviction(4, 6, Some("forged eviction"))),
        |link| link.turns[2].row.location = under(2, 5),
        |link| {
            link.turns
                .retain(|row| row.row.location != Location::Withdrawn);
        },
    ];
    for forge in forgeries {
        let mut parent = log();
        rounds(&mut parent, 4);
        cut(&mut parent, 3, 4, Some("inner"));
        cut(&mut parent, 2, 5, Some("outer"));
        parent.rewind(7);
        let actor = inherited(&parent.context);
        assert_eq!(actor.turns[2].row.location, under(3, 4));
        assert_eq!(actor.turns[6].row.location, Location::Withdrawn);
        let mut forged = actor.clone();
        forge(&mut forged);
        assert_ne!(actor, forged);
        let id = AgentId::new(1);
        let started = Started {
            lineage: Lineage::Helper {
                parent: parent.context.agent(),
            },
            name: "invalid".into(),
            selected: Selected::for_test("model"),
            grants: RecordedGrants::default(),
        };
        let spawn = Decision::Spawn {
            child: id,
            started,
            task: "task".into(),
            inherited: Some(forged),
            system: String::new(),
            rows: vec![
                Forensic::HarnessResult {
                    text: "attempted spawn".into(),
                }
                .into(),
            ],
        };
        let before = parent.run.dir.read(RECORD).unwrap();
        let mut actor_context = parent.context.clone();
        let result = parent
            .run
            .append(Line::Decision(spawn.clone()), Some(&mut actor_context));
        assert!(matches!(result, Err(AppendError::Refused(_))));
        assert_eq!(parent.run.dir.read(RECORD).unwrap(), before);
        assert!(parent.run.log.node(id).is_none());
        assert_sealed_refusal(&parent.run.dir, 0, &Line::Decision(spawn), "exact snapshot");
    }
}

#[test]
fn fold_equals_memo_across_nested_evictions() {
    let mut live = log();
    rounds(&mut live, 4);
    cut(&mut live, 3, 4, Some("inner"));
    cut(&mut live, 2, 5, Some("outer"));
    cut(&mut live, 1, 6, None);
    rounds(&mut live, 1);
    let memo = scanned(&live.run.dir, live.context.agent());
    assert_eq!(wire(&memo), wire(&live.context));
    assert_eq!(memo.history_bytes(), live.context.history_bytes());
    assert_eq!(memo.transcript_index(), live.context.transcript_index());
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
        log.context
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
        matches!(step(&mut context, Transcript::Cleared), Err(Refusal { .. })),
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
        Err(Refusal { reason, .. }) if reason.contains("moved past")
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

/// A turn whose source file will not read back is refused as unreadable, by
/// the file's name.
#[test]
fn an_unreadable_source_refuses_the_read_back() {
    let source = AgentId::new(7);
    let run = OwnDir::for_test("unreadable-parent").expect("a test directory");
    let mut departed = there(1, span(1, 1), Role::User, "one", 10);
    departed.body = Body::Evicted {
        at: Pointer {
            source,
            loci: vec![Locus::placeholder(Seq::new(1, 0))],
        },
        under: span(1, 1),
    };
    let context = Context {
        table: Table::seeded(
            AgentId::new(0),
            run.clone(),
            vec![departed],
            vec![eviction(1, 1, None)],
        ),
        ..Context::new(AgentId::new(0), run.clone())
    };
    let error = context.read_transcript(&[1]).unwrap_err();
    let named = run.path().join(RECORD);
    assert!(matches!(error,
        ContextFailure::ReadBack { turn, source: actual_source, record, cause: crate::failure::RecordReadFailure::Io(_) }
        if turn == 1u64.into() && actual_source == source.get().into()
            && record == ral_core::text::quote_native(named.as_os_str())));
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
    let failure = step(&mut context, protocol).unwrap_err();
    assert!(failure.reason.contains("witnessed birth"));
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
