use super::table::holder;
use super::*;
use crate::failure::{ContextFailure, WithdrawalEvidence};
use crate::record::{AgentId, Refusal, Seq, ToolResult, Voice, fixture_dir};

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
        moved: false,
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
            thinker: None,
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
            thinker: None,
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
            thinker: None,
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

#[test]
fn a_message_is_labelled_by_its_first_line_or_else_its_declared_intent() {
    let prose = ChatMessage::assistant("now the write\nsecond line");
    for (message, label) in [
        (called(Some("sweep the tree")), "sweep the tree"),
        (called(None), ""),
        (prose, "now the write"),
    ] {
        assert_eq!(message_label(&message), label);
    }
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

/// A prefix that is one eviction alone would rewrite it with no note, saving
/// nothing: no plan.
#[test]
fn a_plan_is_the_least_prefix_that_spares_the_newest_turn() {
    let context = under_a_note();
    assert_eq!(context.current_prompt(), Some(41));
    for (keep, planned) in [
        (0, Some(span(1, 42))),
        (200, Some(span(1, 41))),
        (249, Some(span(1, 41))),
        (250, None),
        (1000, None),
    ] {
        assert_eq!(context.plan_forced_eviction(keep), planned, "keep {keep}");
    }
    assert_eq!(context.resolve_cut(span(41, 41)), Ok(()), "the live prompt");
    let mut context = exchanges(2);
    assert_eq!(context.plan_forced_eviction(0), Some(span(1, 3)));
    evict(&mut context, 1, 3, None).expect("a forced eviction");
    assert_eq!(context.plan_forced_eviction(0), None);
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
    assert_eq!(
        context.rewindable(6).unwrap_err().describe(),
        "turn 6 was already rewound or cleared away; the earliest you can rewind to is turn 1"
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

#[test]
fn a_system_prompt_replaces_the_last_and_leaves_an_open_batch_alone() {
    let mut context = Context::new(AgentId::new(0), fixture_dir());
    let awaiting = || State::AwaitingToolResults {
        pending: ["call".into()].into(),
        dispatched: None,
    };
    context.state = awaiting();
    for text in ["first", "second"] {
        step(&mut context, Transcript::System { text: text.into() }).unwrap();
    }
    assert_eq!(&**context.system(), "second");
    assert_eq!(context.transcript_index(), []);
    assert_eq!(context.state, awaiting());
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
