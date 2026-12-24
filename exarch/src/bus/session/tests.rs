use super::*;
use crate::bus::seam::rows_of;
use crate::bus::{FleetBus, Run, commits};
use crate::failure::{ContextFailure, RecordReadFailure};
use crate::provider::scripted::Script;
use crate::provider::{Provider, Tuning};
use crate::record::inflight::UNRUN_TOOL_CALL;
use crate::record::{
    Birth, BirthKind, BlockId, Cause, Control, Decision, Display, Forensic, Hit, Life, Lineage,
    LocalControl, LocalPost, LocalSender, Memory, NodeKind, Post, PostId, QuiesceReason, Record,
    Recorded, ScheduleOrigin, SeedKind, Selected, Sender, Span, Speaker, Spent, Status, ToolResult,
    Transcript, TranscriptPart, TranscriptTurn, Verb, Verdict, Voice, commit_line,
    recover::{Outcome, ResumeOptions, ValidatedTree, admit, plan, scan},
};
use genai::chat::{ContentPart, ToolCall};
use ral_core::own::TestDir;
use ral_core::process::SessionScope;
use regex::Regex;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

mod acceptance;
mod dispatch;
mod fork;
mod laws;
mod repeat;

fn fixture_dir(tag: &str) -> TestDir {
    OwnDir::for_test(&format!("record-{tag}")).expect("run directory")
}

fn scanned(dir: &OwnDir) -> ValidatedTree {
    scan(dir.open_update(RECORD).unwrap(), dir).unwrap()
}

fn read_context(log: &AgentLog) -> Context {
    scanned(log.context().run_dir())
        .replay
        .context(log.id())
        .unwrap()
        .clone()
}

fn founding(dir: &OwnDir, system: &str, grants: RecordedGrants) -> AgentLog {
    let scope = SessionScope::default();
    let started = Started {
        name: "main".into(),
        selected: Selected::for_test("model"),
        grants,
        began: None,
    };
    let (run, birth) = Run::found(
        dir,
        &scope,
        FleetBus::session().0,
        Decision::Found {
            started: started.clone(),
            resumable: true,
            place: None,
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
        shells: crate::record::recover::Shells::Here,
    }
}

/// Preflight's answer when every open agent reopens as recorded, a recurring
/// booking moving one past the resume time.
fn ready(tree: &ValidatedTree, options: &ResumeOptions) -> BTreeMap<AgentId, Outcome> {
    tree.replay
        .forest()
        .iter()
        .filter(|(_, node)| node.is_open())
        .map(|(id, _)| {
            let control = tree.replay.control(id);
            let due = control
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
                selected: Box::new(control.model().selected().clone()),
                system: tree.replay.context(id).unwrap().system().to_string(),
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
    let recovered = recovery.commit().unwrap();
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
    let started = scanned(dir).replay.head(log.id()).started.clone();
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
    s.append_user(user.into(), Voice::Human, None).unwrap();
    s.append_assistant(ChatMessage::assistant(answer), None, None)
        .unwrap();
}

fn complete_tool(log: &mut AgentLog, id: &str, content: &str) {
    log.begin_tool_call(id.into(), "pwd".into(), "test call".into())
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

/// The shown nodes by span, oldest first: `(n, n)` for turn `n`.
fn shown(context: &Context) -> Vec<(u64, u64)> {
    let ends = |row: &crate::record::Row| (row.span.from(), row.span.to());
    context.rows().iter().map(ends).collect()
}

fn span(from: u64, to: u64) -> Span {
    Span::new(from, to).expect("a test names a run first turn first")
}

/// Give the list and fold it in.
fn gist_and_fold(log: &mut AgentLog, list: &[(u64, u64, &str)]) {
    log.gist(list).unwrap();
    log.fold(None).unwrap();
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

/// A `mnemon` helper in the parent's run.
fn mnemon(parent: &AgentLog, child_id: AgentId) -> AgentLog {
    fork_selected(parent, child_id, Selected::for_test("model"))
}

fn fork_selected(parent: &AgentLog, child: AgentId, selected: Selected) -> AgentLog {
    let started = Started {
        name: format!("child-{child}"),
        selected,
        grants: RecordedGrants::default(),
        began: None,
    };
    let spawn = Decision::Birth(Birth {
        child,
        actor: parent.id(),
        started: started.clone(),
        kind: BirthKind::Helper {
            task: "task".into(),
            memory: Memory::Mnemon,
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
    let birth = run.write(spawn, None).unwrap().commits.pop().unwrap();
    AgentLog::born(
        run.emitter(child),
        parent.context().run_dir(),
        &started,
        &birth,
        Some(parent.context()),
    )
}

fn openings(read: &[TranscriptTurn]) -> Vec<&str> {
    read.iter()
        .flat_map(|turn| &turn.messages)
        .filter_map(|message| match message.parts.first() {
            Some(TranscriptPart::Text { content }) => Some(content.as_str()),
            _ => None,
        })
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
    s.resume_note("inherited", "").unwrap();
    complete_round(&mut s, "prompt", "answer");
    s.append_user("tool prompt".into(), Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None, None)
        .unwrap();
    complete_tool(&mut s, "call", "result");
    s.append_steering("steer".into(), Voice::Human, None)
        .unwrap();
    s.append_assistant(ChatMessage::assistant("finished"), None, None)
        .unwrap();

    let kinds: Vec<_> = s.context().rows().iter().map(|row| row.kind).collect();
    assert_eq!(
        kinds,
        [
            NodeKind::Message,
            NodeKind::Person,
            NodeKind::Own,
            NodeKind::Person,
            NodeKind::Own,
            NodeKind::Own,
        ]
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
    gist_and_fold(&mut s, &[(3, 4, "two")]);
    complete_round(&mut s, "three", "three");
    assert_eq!(s.context().current_prompt(), Some(5));
    gist_and_fold(&mut s, &[(1, 2, "one")]);
    complete_round(&mut s, "four", "four");
    assert_eq!(s.context().current_prompt(), Some(7));
    assert_eq!(
        s.context().current_turn(),
        Some(8),
        "the newest turn is the answer"
    );
}

/// The context a resume folds from the file is the live one.
fn assert_same_context(live: &Context, scanned: &Context, when: &str) {
    assert_eq!(live.rows(), scanned.rows(), "{when}");
    assert_eq!(live.any_waiting(), scanned.any_waiting(), "{when}");
    assert_eq!(live.next_id(), scanned.next_id(), "{when}");
    assert_eq!(live.system(), scanned.system(), "{when}");
    assert_eq!(live.in_flight(), scanned.in_flight(), "{when}");
    assert_eq!(live.answered_at(), scanned.answered_at(), "{when}");
    assert!(
        live.pending_calls().eq(scanned.pending_calls()),
        "calls {when}"
    );
    assert_eq!(live.is_ready(), scanned.is_ready(), "{when}");
    assert_eq!(
        live.is_awaiting_assistant(),
        scanned.is_awaiting_assistant(),
        "{when}"
    );
    let shown = |context: &Context| serde_json::to_value(context.rendered()).unwrap();
    assert_eq!(shown(live), shown(scanned), "{when}");
}

/// A turn marker carries no model content, so it contributes no message.
#[test]
fn a_transcript_read_answers_each_closed_turn_and_never_the_one_being_written() {
    let mut s = fresh_root();
    s.append_user("first prompt".into(), Voice::Human, None)
        .unwrap();
    s.seam().emit_or_end(Forensic::TurnStarted {
        turn: s.context().next_id(),
        tuning: Tuning::default(),
        via: None,
    });
    s.append_assistant(ChatMessage::assistant("first answer"), None, None)
        .unwrap();
    let read = s.context().read_transcript(span(1, 2)).unwrap();
    let shown: Vec<_> = read
        .iter()
        .map(|turn| {
            let [message] = turn.messages.as_slice() else {
                panic!("one message a turn, got {:?}", turn.messages)
            };
            let [TranscriptPart::Text { content: text }] = message.parts.as_slice() else {
                panic!("one part, got {:?}", message.parts)
            };
            (turn.turn.0, turn.kind, message.role, text.as_str())
        })
        .collect();
    assert_eq!(
        shown,
        [
            (1, NodeKind::Person, Speaker::User, "first prompt"),
            (2, NodeKind::Own, Speaker::Assistant, "first answer"),
        ]
    );

    s.append_user("work".into(), Voice::Human, None).unwrap();
    s.append_assistant(assistant_with_tool("call"), None, None)
        .unwrap();
    complete_tool(&mut s, "call", "an answer still open");
    for (of, refusal) in [
        (span(3, 4), ContextFailure::CurrentlyWritten(4u64.into())),
        (span(3, 9), ContextFailure::NoTurn(9u64.into())),
    ] {
        let context = s.context();
        assert_eq!(context.read_transcript(of).unwrap_err(), refusal);
        assert_eq!(
            context
                .grep_transcript(&regex("answer"), Some(of))
                .unwrap_err(),
            refusal
        );
    }
    assert_eq!(s.context().read_transcript(span(3, 3)).unwrap().len(), 1);
    let found = s.context().grep_transcript(&regex("answer"), None).unwrap();
    assert_eq!(found.total.0, 1, "the open turn is not searched");
}

/// A clear is a rewind to the start that keeps the system prompt: one file,
/// one `cleared` line, every turn gone, the next prompt above them all; and it
/// waits for a batch in flight.
#[test]
fn a_clear_withdraws_every_turn_in_the_same_file() {
    let sessions = fixture_dir("clear");
    let mut s = founding(&sessions, "be brief", RecordedGrants::default());
    complete_round(&mut s, "one", "one");
    complete_round(&mut s, "two", "two");
    gist_and_fold(&mut s, &[(3, 4, "two")]);

    s.prepare_clear().unwrap();
    clear_root(&mut s);
    assert_eq!(sessions.list().unwrap().len(), 1, "{RECORD} alone");
    let cleared = |r: &Record| matches!(r, Record::Transcript(Transcript::Cleared));
    assert!(records(&s).iter().any(cleared));
    assert_eq!(s.context().rendered().len(), 0, "no gist survives");
    assert_eq!(&**s.context().system(), "be brief");
    assert!(s.context().is_ready());
    assert_eq!(
        s.context().read_transcript(span(1, 4)).unwrap_err(),
        ContextFailure::NoTurn(1u64.into())
    );
    complete_round(&mut s, "fresh", "fresh");
    assert_eq!(s.context().current_prompt(), Some(5));

    s.append_user("work".into(), Voice::Human, None).unwrap();
    s.append_assistant(assistant_with_tool("call"), None, None)
        .unwrap();
    assert!(matches!(
        s.prepare_clear(),
        Err(Uncommitted::Refused(ContextFailure::Mutation {
            operation: ContextOperation::Clear,
            state: crate::failure::ContextState::AwaitingToolResults { pending, dispatched: false },
        })) if pending.to_u64() == 1
    ));
}

#[test]
fn resume_matches_live_after_every_edit() {
    type Edit = fn(&mut AgentLog);
    let mut live = fresh_root();
    for prompt in ["one", "two", "three", "four"] {
        complete_round(&mut live, prompt, prompt);
    }
    let edits: [(&str, Edit); 10] = [
        ("a list", |log| log.gist(&[(3, 4, "inner")]).unwrap()),
        ("a fold", |log| log.fold(None).unwrap()),
        ("a round", |log| complete_round(log, "five", "five")),
        ("a wider list", |log| log.gist(&[(2, 5, "outer")]).unwrap()),
        ("a rewind past a waiting gist", |log| log.rewind(7).unwrap()),
        ("a round after it", |log| {
            complete_round(log, "again", "again");
        }),
        ("rows that are no turn's", |log| {
            log.seam().emit_or_end(Forensic::Nudge {
                cause: "retry".into(),
                spent: Some(Spent { used: 1, max: 2 }),
            });
        }),
        ("copied lines", |log| {
            let provider = Provider::scripted("glm-6", Script::new());
            let copied = log.context().copied(0, &provider);
            log.fold(copied).unwrap();
        }),
        ("a clear", clear_root),
        ("a fresh round", |log| {
            complete_round(log, "fresh", "fresh");
        }),
    ];
    for (edit, act) in edits {
        act(&mut live);
        assert_same_context(live.context(), &read_context(&live), edit);
    }
    assert_eq!(live.context().rendered().len(), 2);
}

/// What comes back from the log is what the model was sent, and nothing but
/// the file carries a covered turn's address.
#[test]
fn a_gisted_turn_reads_back_byte_for_byte_live_and_resumed() {
    let mut live = fresh_root();
    complete_round(&mut live, "one", "answer one");
    complete_round(&mut live, "two", "answer two");
    let read = |context: &Context| format!("{:?}", context.read_transcript(span(1, 2)).unwrap());
    let before = read(live.context());
    gist_and_fold(&mut live, &[(1, 2, "one")]);
    assert_eq!(live.context().event_count(), 3, "no covered row stays");
    assert_eq!(read(live.context()), before);
    let resumed = read_context(&live);
    assert_eq!(shown(&resumed), [(1, 2), (3, 3), (4, 4)]);
    assert_eq!(read(&resumed), before);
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
    assert_eq!(answer.total.0, 150);
    assert_eq!(answer.hits.len(), 100);
    assert_eq!(answer.hits[0].line.0, 1);
    assert_eq!(answer.hits[99].line.0, 100);
}

/// What was rewound or cleared away no verb finds: in the live agent, after a
/// resume, and in a child born later.
#[test]
fn a_word_of_the_withdrawn_turns_is_found_nowhere() {
    for clear in [false, true] {
        let mut log = fresh_root();
        complete_round(&mut log, "one", "one");
        complete_round(&mut log, "zyzzyva", "zyzzyva");
        gist_and_fold(&mut log, &[(1, 2, "one")]);
        complete_round(&mut log, "zyzzyva", "zyzzyva");
        log.gist(&[(3, 5, "zyzzyva")]).unwrap();
        if clear {
            clear_root(&mut log);
        } else {
            log.rewind(3).unwrap();
        }
        let unknown = |context: &Context, when: &str| {
            let found = context.grep_transcript(&regex("zyzzyva"), None).unwrap();
            assert_eq!(found.total.0, 0, "{when}");
            assert_eq!(
                context.read_transcript(span(3, 3)).unwrap_err(),
                ContextFailure::NoTurn(3u64.into()),
                "{when}"
            );
            assert_eq!(
                context.opened(span(3, 5), |_| 0).unwrap_err(),
                ContextFailure::NoTurn(3u64.into()),
                "{when}"
            );
            let seen = format!(
                "{:?} {:?} {:?}",
                context.rendered(),
                context.rows(),
                context.listed(|_| 0)
            );
            assert!(!seen.contains("zyzzyva"), "{when}: {seen}");
        };
        unknown(log.context(), "live");
        unknown(&read_context(&log), "resumed");
        unknown(mnemon(&log, AgentId::new(1)).context(), "born later");
    }
}

/// Newest first, each hit under the innermost gist over it.
#[test]
fn grep_finds_a_gist_and_what_lies_under_each() {
    let mut log = fresh_root();
    for round in ["one", "two", "three"] {
        complete_round(&mut log, round, round);
    }
    log.gist(&[(1, 4, "one and two"), (1, 2, "one alone")])
        .unwrap();
    let found = log.context().grep_transcript(&regex("one"), None).unwrap();
    let hits: Vec<_> = found.hits.into_iter().map(at).collect();
    let turn = |id, kind, text: &str| (span(id, id), kind, Some(span(1, 2)), text.to_owned());
    assert_eq!(
        hits,
        [
            (span(1, 4), NodeKind::Waits, None, "one and two".into()),
            (
                span(1, 2),
                NodeKind::Waits,
                Some(span(1, 4)),
                "one alone".into()
            ),
            turn(2, NodeKind::Own, "one"),
            turn(1, NodeKind::Person, "one"),
        ]
    );
}

fn at(hit: Hit) -> (Span, NodeKind, Option<Span>, String) {
    (hit.span, hit.kind, hit.under, hit.text)
}

/// Abandoned work is closed by the next prompt, not by a fabricated reply:
/// only a call that never ran is answered.
#[test]
fn abandoned_work_is_kept_whole_and_read_whole() {
    let mut s = fresh_root();
    s.append_user("interrupted".into(), Voice::Human, None)
        .unwrap();
    s.quiesce(QuiesceReason::Cancelled).unwrap();
    assert!(s.context().is_ready());
    s.append_user("run the tools".into(), Voice::Human, None)
        .unwrap();
    let calls = vec![tool_call("ran"), tool_call("never")];
    s.append_assistant(ChatMessage::assistant(calls), None, None)
        .unwrap();
    complete_tool(&mut s, "ran", "result");
    assert!(!s.context().is_ready(), "an outstanding call holds the log");
    s.quiesce(QuiesceReason::Cancelled).unwrap();
    assert!(s.context().is_ready());
    complete_round(&mut s, "next", "answer");
    let rendered = s.context().rendered();
    let roles: Vec<_> = rendered.iter().map(|message| &message.role).collect();
    assert_eq!(
        roles,
        [
            &ChatRole::User,
            &ChatRole::User,
            &ChatRole::Assistant,
            &ChatRole::Tool,
            &ChatRole::Tool,
            &ChatRole::User,
            &ChatRole::Assistant,
        ]
    );
    let answers: Vec<_> = records(&s)
        .into_iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::ToolResult(result)) => Some((result.id, result.content)),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        [("ran", "result"), ("never", UNRUN_TOOL_CALL)].map(|(a, b)| (a.into(), b.into()))
    );
}

/// The dispatch of a call is no material, and a rewind restores the state its
/// turn was opened in; each step is replayed from the file.
#[test]
fn dispatch_leaves_no_material_and_rewind_restores_the_completed_batch_state() {
    let ids = ["a", "c", "b"];
    let mut log = fresh_root();
    log.append_user("where?".into(), Voice::Human, None)
        .unwrap();
    let batch = ChatMessage::assistant(ids.map(tool_call).to_vec());
    log.append_assistant(batch, None, None).unwrap();
    let replays = |log: &AgentLog, when| {
        assert_same_context(log.context(), &read_context(log), when);
    };
    let shown = |log: &AgentLog| serde_json::to_vec(&log.context().rendered()).unwrap();
    let (before, rows) = (shown(&log), log.context().rows());

    log.begin_tool_call("a".into(), "pwd".into(), "locate".into())
        .unwrap();
    let lines = commits(log.seam());
    let dispatch = lines.last().unwrap().records().first.locus();
    assert_eq!(log.context().in_flight(), Some(dispatch));
    assert!(log.context().pending_calls().eq(ids));
    assert_eq!(shown(&log), before);
    assert_eq!(log.context().rows(), rows);
    replays(&log, "with a call in flight");
    assert!(matches!(
        log.rewind(2),
        Err(Uncommitted::Refused(ContextFailure::Mutation { .. }))
    ));

    let result = |id: &str| ToolResult {
        id: id.into(),
        content: format!("result for {id}"),
    };
    log.complete_tool_call(result("a"), false).unwrap();
    assert!(log.context().pending_calls().eq(["c", "b"]));
    replays(&log, "between calls");
    for id in ["c", "b"] {
        log.answer_call(Forensic::Cancelled.into(), result(id))
            .unwrap();
    }
    let complete = shown(&log);
    let rows = log.context().rows();
    log.append_assistant(ChatMessage::assistant("here"), None, None)
        .unwrap();
    log.rewind(3).unwrap();
    assert!(log.context().is_awaiting_assistant());
    assert_eq!(shown(&log), complete);
    assert_eq!(log.context().rows(), rows);
    replays(&log, "after a rewind of the reply");
    log.rewind(2).unwrap();
    assert!(log.context().is_awaiting_assistant());
    assert_eq!(log.context().rendered().len(), 1);
    replays(&log, "after a rewind of the batch");
}

#[test]
fn failed_required_repair_preserves_the_fold_until_resume_commits_it() {
    for bytes in [0, 17] {
        let mut log = fresh_root();
        log.append_user("run".into(), Voice::Human, None).unwrap();
        log.append_assistant(assistant_with_tool("owed"), None, None)
            .unwrap();
        let before = serde_json::to_value(log.context().rendered()).unwrap();
        let prefix = records(&log);
        log.seam().fail_after(bytes);
        let error = log.quiesce(QuiesceReason::Aborted).unwrap_err();
        assert!(
            matches!(
                error.failure(),
                crate::failure::RecordingFailure::Recording {
                    stage: crate::failure::RecordingStage::Append,
                    ..
                }
            ),
            "{error}"
        );
        assert!(!log.context().is_ready());
        assert!(log.seam().check_available().is_err());
        assert_eq!(
            serde_json::to_value(log.context().rendered()).unwrap(),
            before
        );
        assert_eq!(format!("{:?}", records(&log)), format!("{prefix:?}"));
        assert!(
            log.append_user("must refuse".into(), Voice::Human, None)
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
    log.append_user("run".into(), Voice::Human, None).unwrap();
    log.append_assistant(assistant_with_tool("reply"), None, None)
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
        log.append_user("must refuse".into(), Voice::Human, None)
            .is_err()
    );
    let resumed = recover_root(&log);
    assert!(resumed.seam().check_available().is_ok());
    assert_eq!(
        format!("{:?}", &records(&resumed)[..committed.len()]),
        format!("{committed:?}")
    );
    assert_eq!(resumed.context().next_id(), log.context().next_id() + 1);
}

/// A `reply` ends the work it was asked for, so its capstone is earned —
/// and without one the fold could not tell it from an interruption, and
/// would read the whole of that work as its note.
#[test]
fn a_reply_keeps_its_capstone_and_stays_visible() {
    let mut s = fresh_root();
    s.append_user("do the work".into(), Voice::Human, None)
        .unwrap();
    s.append_assistant(assistant_with_tool("call"), None, None)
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

#[test]
fn context_mutation_refusals_keep_operation_state_role_and_result_ids() {
    use crate::failure::{ContextOperation, ContextState};
    let mut log = fresh_root();
    assert_eq!(
        log.render_messages(&Provider::scripted("m", Script::new()))
            .unwrap_err(),
        ContextFailure::Mutation {
            operation: ContextOperation::RenderRequest,
            state: ContextState::ReadyForUser,
        }
    );
    log.append_user("question".into(), Voice::Human, None)
        .unwrap();
    let bytes = log.context().run_dir().read(RECORD).unwrap();
    let syncs = log.seam().sync_count();
    assert!(matches!(
        log.append_assistant(ChatMessage::user("wrong role"), None, None),
        Err(Uncommitted::Refused(ContextFailure::AssistantRole(role))) if role == "user"
    ));
    let reply =
        |ids: [&str; 2]| ChatMessage::assistant(ids.into_iter().map(tool_call).collect::<Vec<_>>());
    for (ids, expected) in [
        (["a", ""], ContextFailure::EmptyCallId),
        (["a", "a"], ContextFailure::RepeatedCallId("a".into())),
    ] {
        assert!(
            matches!(log.append_assistant(reply(ids), None, None), Err(Uncommitted::Refused(cause)) if cause == expected)
        );
    }
    assert_eq!(log.context().run_dir().read(RECORD).unwrap(), bytes);
    assert_eq!(log.seam().sync_count(), syncs);
    assert_eq!(log.context().pending_calls().count(), 0);
    log.append_assistant(reply(["a", "b"]), None, None).unwrap();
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
        log.begin_tool_call("b".into(), "pwd".into(), "working".into()),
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

    log.begin_tool_call("a".into(), "pwd".into(), "working".into())
        .unwrap();
    let bytes = log.context().run_dir().read(RECORD).unwrap();
    let dispatch = log.context().in_flight().unwrap().clone();
    for (operation, refused) in [
        (
            ContextOperation::DispatchCall,
            log.begin_tool_call("a".into(), "pwd".into(), "working".into()),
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
    assert_eq!(back.replay.head(log.id()).started.grants, grants);
    assert_eq!(&**back.replay.context(log.id()).unwrap().system(), "sys");
}
