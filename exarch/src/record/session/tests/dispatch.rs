use super::*;
use crate::bus::{FleetSink, Signal, UsageMeter, channel};
use crate::card::{Card, Change, Effect, Landed, Mark};
use crate::failure::{RecordingFailure, RecordingStage};
use crate::record::{BlockKind, Blocks, Burst, View, replay};
use genai::chat::ToolResponse;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Observation, Observed, Read, WriteOutcome};
use ral_core::process::SessionScope;
use serde_json::to_value;

const IDS: [&str; 3] = ["a", "b", "c"];
const FIRST_RESULT: &str = "a actually finished\nwith this exact text\n";

fn assistant_batch() -> ChatMessage {
    ChatMessage::assistant(IDS.map(tool_call).to_vec())
}

fn batch(sessions: &OwnDir) -> AgentLog {
    let (mut log, ..) = AgentLog::create(
        sessions,
        AgentId::new(0),
        Opening {
            parent: None,
            name: "main",
            returns: false,
            selected: &Selected::for_test("model"),
            system: "",
            inherited: None,
            grants: RecordedGrants::default(),
        },
    )
    .unwrap();
    log.append_user("run the batch".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(assistant_batch(), None).unwrap();
    log
}

fn reopen(sessions: &OwnDir, at_unix_ms: u64) -> AgentLog {
    AgentLog::reopen(
        sessions,
        AgentId::new(0),
        &Selected::for_test("model"),
        false,
        "",
        at_unix_ms,
    )
    .unwrap()
    .0
}

fn assert_line(commit: &Commit, expected: &[Record]) {
    assert_eq!(
        to_value(
            commit
                .records()
                .iter()
                .map(Recorded::value)
                .collect::<Vec<_>>()
        )
        .unwrap(),
        to_value(expected).unwrap(),
        "commit {}",
        commit.number()
    );
}

fn begin(log: &mut AgentLog, id: &str) -> BlockId {
    log.begin_tool_call(id.into(), "pwd".into(), format!("run {id}"))
        .unwrap();
    let lines = commits(log);
    let line = lines.last().unwrap();
    assert_line(
        line,
        &[
            Transcript::ToolDispatched { id: id.into() }.into(),
            Display::ToolCall {
                tool: RAL_TOOL.into(),
                cmd: "pwd".into(),
                summary: Some(format!("run {id}")),
            }
            .into(),
        ],
    );
    assert_eq!(
        log.context().in_flight(),
        Some(line.records().first.locus())
    );
    BlockId::new(line.records().rest[0].locus().seq())
}

fn read(path: &str, deferred: bool) -> Display {
    Display::Observation {
        value: Observation {
            site: ral_core::test_helper::site(),
            start: 0,
            end: 0,
            principal: None,
            what: Observed::Read(Read { path: path.into() }),
        }
        .encode(),
        deferred,
    }
}

fn change(path: &str, deferred: bool) -> Display {
    Display::Change {
        change: Change {
            path: path.into(),
            outcome: WriteOutcome::Committed,
            diff: None,
        },
        deferred,
    }
}

fn witness(log: &AgentLog, path: &str) -> Recorded<Record> {
    log.record_emitter().emit(change(path, false)).unwrap()
}

fn result(id: &str, content: &str) -> ToolResult {
    ToolResult {
        id: id.into(),
        content: content.into(),
    }
}

fn assert_answers_line<'a>(
    line: &Commit,
    answers: impl IntoIterator<Item = (&'a str, &'a str)>,
    verdict: Option<(BlockId, bool)>,
) {
    let mut expected = Vec::new();
    for (index, (id, content)) in answers.into_iter().enumerate() {
        expected.push(Transcript::ToolResult(result(id, content)).into());
        if index == 0
            && let Some((call, failed)) = verdict
        {
            expected.push(
                Display::Verdict {
                    call,
                    verdict: Verdict {
                        lines: u32::try_from(content.lines().count()).unwrap(),
                        failed,
                    },
                }
                .into(),
            );
        }
    }
    assert_line(line, &expected);
}

fn interrupted(stop: &str, witnesses: &[&str]) -> String {
    let header = format!(
        "[EXARCH // {stop} after this call was dispatched: it may have run in part, and processes it started may still be running."
    );
    if witnesses.is_empty() {
        format!("{header}]\n[EXARCH // it recorded no effect before the stop.]")
    } else {
        format!(
            "{header} Witnessed before the stop:]\n- {}\n[EXARCH // nothing else of this call was recorded.]",
            witnesses.join("\n- ")
        )
    }
}

fn assert_settled(log: &AgentLog, answers: [&str; 3]) {
    let context = log.context();
    assert!(context.is_ready());
    assert!(context.in_flight().is_none());
    assert_eq!(context.pending_calls().count(), 0);
    assert_eq!(survey(log), [(1, 1), (2, 2)]);
    let expected = [ChatMessage::user("run the batch"), assistant_batch()]
        .into_iter()
        .chain(
            IDS.into_iter()
                .zip(answers)
                .map(|(id, text)| ChatMessage::from(ToolResponse::new(id, text))),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        to_value(log.render_messages().unwrap()).unwrap(),
        to_value(expected).unwrap()
    );
}

fn assert_resume_line(commit: &Commit, at_unix_ms: u64) {
    assert_line(
        commit,
        &[Record::Control(Control::SessionResumed {
            selected: Selected::for_test("model"),
            returns: false,
            at_unix_ms,
        })],
    );
}

#[derive(Debug)]
enum Step {
    Dispatch(&'static str),
    WitnessA,
    CompleteA,
    TearCompletionA,
}

#[test]
fn batch_crash_cuts_repair_only_owed_answers_and_second_reopen_adds_no_tool_record() {
    use Step::{CompleteA, Dispatch, TearCompletionA, WitnessA};
    const TEAR_AT: usize = 17;
    let empty = interrupted("exarch stopped", &[]);
    let observed = interrupted("exarch stopped", &["a.txt: written"]);
    let unrun = UNRUN_TOOL_CALL;
    let cases: &[(&[Step], [&str; 3])] = &[
        (&[], [unrun, unrun, unrun]),
        (&[Dispatch("a")], [&empty, unrun, unrun]),
        (&[Dispatch("a"), WitnessA], [&observed, unrun, unrun]),
        (
            &[Dispatch("a"), WitnessA, TearCompletionA],
            [&observed, unrun, unrun],
        ),
        (
            &[Dispatch("a"), WitnessA, CompleteA],
            [FIRST_RESULT, unrun, unrun],
        ),
        (
            &[Dispatch("a"), WitnessA, CompleteA, Dispatch("b")],
            [FIRST_RESULT, &empty, unrun],
        ),
    ];
    for &(steps, answers) in cases {
        let sessions = sessions_root("batch-crash-cut");
        let mut log = batch(&sessions);
        let mut dispatched = None;
        let torn = matches!(steps.last(), Some(TearCompletionA));
        for step in steps {
            match step {
                Dispatch(id) => dispatched = Some(begin(&mut log, id)),
                WitnessA => drop(witness(&log, "a.txt")),
                CompleteA => {
                    log.complete_tool_call(result("a", FIRST_RESULT), false)
                        .unwrap();
                    assert_answers_line(
                        commits(&log).last().unwrap(),
                        [("a", FIRST_RESULT)],
                        Some((dispatched.take().unwrap(), false)),
                    );
                }
                TearCompletionA => {
                    log.record_emitter().fail_after(TEAR_AT);
                    assert!(matches!(
                        log.complete_tool_call(result("a", FIRST_RESULT), false),
                        Err(Uncommitted::Unavailable(_))
                    ));
                    assert_eq!(log.context().pending_calls().collect::<Vec<_>>(), IDS);
                }
            }
        }
        let path = record_path(&log);
        let before = fs::read(&path).unwrap();
        let lines = commits(&log);
        let sealed_end = usize::try_from(lines.last().unwrap().bytes().end).unwrap();
        let (sealed, tail) = before.split_at(sealed_end);
        assert_eq!(tail.len(), if torn { TEAR_AT } else { 0 });
        drop(log);

        let log = reopen(&sessions, 1);
        let after = fs::read(&path).unwrap();
        assert!(
            after.starts_with(sealed),
            "cut {steps:?} changed its sealed prefix"
        );
        let quarantine = path.with_extension("jsonl.crash");
        if torn {
            assert_eq!(fs::read(quarantine).unwrap(), tail);
        } else {
            assert!(!quarantine.exists());
        }
        let resumed = commits(&log);
        let [repair, resume] = &resumed[lines.len()..] else {
            panic!("cut {steps:?} must append one repair and one resume");
        };
        let already_answered = usize::from(steps.iter().any(|step| matches!(step, CompleteA)));
        assert_answers_line(
            repair,
            IDS.into_iter().zip(answers).skip(already_answered),
            dispatched.map(|call| (call, true)),
        );
        assert_resume_line(resume, 1);
        assert_settled(&log, answers);
        drop(log);

        let log = reopen(&sessions, 2);
        assert!(fs::read(&path).unwrap().starts_with(&after));
        let again = commits(&log);
        let [resume] = &again[resumed.len()..] else {
            panic!("cut {steps:?} must append only its second resume");
        };
        assert_resume_line(resume, 2);
        assert_settled(&log, answers);
    }
}

#[test]
fn live_abort_and_restart_partition_the_same_batch_with_only_the_stop_wording_changed() {
    let sessions = sessions_root("live-and-restarted-batch");
    let mut live = batch(&sessions);
    let mut published = commits(&live);
    let (tx, rx) = channel();
    live.record_emitter().attach(Box::new(FleetSink {
        id: live.id(),
        tx: tx.downgrade(),
        meter: UsageMeter::default(),
    }));
    let a = begin(&mut live, "a");
    drop(witness(&live, "a.txt"));
    live.complete_tool_call(result("a", FIRST_RESULT), false)
        .unwrap();
    let b = begin(&mut live, "b");
    let emitter = live.record_emitter();
    let syncs = emitter.sync_count();
    drop(witness(&live, "b.txt"));
    let seen = emitter.emit(read("seen.txt", false)).unwrap();
    let worker = NonEmpty {
        first: change("worker-a.txt", true).into(),
        rest: vec![
            change("worker-b.txt", true).into(),
            read("later.txt", true).into(),
            Display::Card {
                card: Card(vec![Mark::heading("worker status")]),
            }
            .into(),
            change("worker-c.txt", true).into(),
        ],
    };
    drop(emitter.commit(worker.clone()).unwrap());
    let (_, synced, lines) = emitter
        .reader()
        .since(Some(Cursor::before(seen.locus())))
        .unwrap();
    let lines = lines.collect::<io::Result<Vec<_>>>().unwrap();
    let [foreground, background] = lines.as_slice() else {
        panic!("the worker batch is one line after the foreground read");
    };
    assert_eq!(foreground.records().first.locus(), seen.locus());
    assert_line(background, &worker.into_iter().collect::<Vec<_>>());
    assert!(foreground.number() > synced && background.number() > synced);
    drop(emitter.emit(read("seen.txt", false)).unwrap());
    drop(emitter.emit(read("later.txt", false)).unwrap());
    drop(witness(&live, "b-after.txt"));
    assert_eq!(emitter.sync_count(), syncs);
    drop(emitter);
    let path = record_path(&live);
    let cut = fs::read(&path).unwrap();

    live.quiesce(QuiesceReason::Aborted).unwrap();
    let witnesses = [
        "b.txt: written",
        "read seen.txt",
        "read seen.txt",
        "read later.txt",
        "b-after.txt: written",
    ];
    let faulted = interrupted("the deliberation faulted", &witnesses);
    let live_answers = [FIRST_RESULT, &faulted, UNRUN_TOOL_CALL];
    assert_settled(&live, live_answers);
    let rows = live.context().transcript_index();
    published.extend(
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|signal| match signal {
            Signal::Commit(_, commit) => Some(commit),
            _ => None,
        }),
    );
    assert_answers_line(
        published.last().unwrap(),
        [("b", faulted.as_str()), ("c", UNRUN_TOOL_CALL)],
        Some((b, true)),
    );
    let mut blocks = Blocks::default();
    for record in published.iter().flat_map(Commit::records) {
        blocks.try_step(record).unwrap();
    }
    let assert_display = |blocks: &Blocks, interrupted: &str| {
        let calls = blocks
            .blocks()
            .iter()
            .filter_map(|block| match block.kind() {
                BlockKind::Burst(burst) => Some(burst),
                _ => None,
            })
            .flat_map(Burst::calls)
            .map(|call| {
                let reads = call
                    .effects()
                    .iter()
                    .map(|effect| {
                        let Effect::Read(read) = effect else {
                            panic!("unexpected call effect: {effect:?}")
                        };
                        read.path.as_str()
                    })
                    .collect::<Vec<_>>();
                (call.id(), call.intent(), call.verdict(), reads)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                (a, "run a", Some(Verdict::of(FIRST_RESULT, false)), vec![]),
                (
                    b,
                    "run b",
                    Some(Verdict::of(interrupted, true)),
                    vec!["seen.txt", "later.txt"]
                ),
            ]
        );
        let outside = blocks
            .blocks()
            .iter()
            .filter_map(|block| match block.kind() {
                BlockKind::Changes { changes, deferred } => Some((
                    if *deferred {
                        "worker changes"
                    } else {
                        "foreground changes"
                    },
                    changes
                        .iter()
                        .map(|change| change.path.as_str())
                        .collect::<Vec<_>>(),
                )),
                BlockKind::Observation {
                    landed: Landed::Effect(Effect::Read(read)),
                } => Some(("worker read", vec![read.path.as_str()])),
                BlockKind::Card { .. } => Some(("worker card", vec![])),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            outside,
            [
                ("foreground changes", vec!["a.txt"]),
                ("foreground changes", vec!["b.txt"]),
                ("worker changes", vec!["worker-a.txt", "worker-b.txt"]),
                ("worker read", vec!["later.txt"]),
                ("worker card", vec![]),
                ("worker changes", vec!["worker-c.txt"]),
                ("foreground changes", vec!["b-after.txt"]),
            ]
        );
    };
    assert_display(&blocks, &faulted);
    drop(live);

    let reopened = reopen(&sessions, 1);
    assert_eq!(reopened.context().transcript_index(), rows);
    assert_settled(&reopened, live_answers);
    let replayed = commits(&reopened);
    assert_eq!(replayed.len(), published.len() + 1);
    for (live, disk) in published.iter().zip(&replayed) {
        assert_eq!(
            (live.number(), live.bytes(), live.at_unix_ms()),
            (disk.number(), disk.bytes(), disk.at_unix_ms())
        );
        assert_eq!(live.records().rest.len(), disk.records().rest.len());
        for (live, disk) in live.records().iter().zip(disk.records()) {
            assert_eq!(live.locus(), disk.locus());
            assert_eq!(live.at_unix_ms(), disk.at_unix_ms());
            assert_eq!(
                to_value(live.value()).unwrap(),
                to_value(disk.value()).unwrap()
            );
        }
    }
    let fold = |log: &AgentLog| {
        replay::<View>(log.dir().open(RECORD).unwrap(), &path, Blocks::default()).unwrap()
    };
    assert_display(&fold(&reopened), &faulted);
    drop(reopened);

    fs::write(&path, cut).unwrap();
    let restarted = reopen(&sessions, 2);
    let stopped = interrupted("exarch stopped", &witnesses);
    assert_settled(&restarted, [FIRST_RESULT, &stopped, UNRUN_TOOL_CALL]);
    assert_display(&fold(&restarted), &stopped);
}

#[test]
fn a_live_evidence_read_failure_latches_the_writer_without_appending_repair() {
    enum Damage {
        NonJson,
        MissingCommit,
        MissingNewline,
    }
    for damage in [
        Damage::NonJson,
        Damage::MissingCommit,
        Damage::MissingNewline,
    ] {
        let sessions = sessions_root("unreadable-dispatch-evidence");
        let mut log = batch(&sessions);
        begin(&mut log, "a");
        drop(witness(&log, "first.txt"));
        let damaged = witness(&log, "unreadable.txt");
        let writer = log.record_emitter();
        let home = SessionScope::default().child();
        writer.bind(home.clone());
        let path = record_path(&log);
        let intact = fs::read(&path).unwrap();
        let mut corrupt = intact.clone();
        let start = usize::try_from(damaged.locus().bytes().start).unwrap();
        let expected = match damage {
            Damage::NonJson => {
                corrupt[start] = b'!';
                "is not JSON"
            }
            Damage::MissingCommit => {
                corrupt.truncate(start);
                "without the newline"
            }
            Damage::MissingNewline => {
                assert_eq!(corrupt.pop(), Some(b'\n'));
                "without the newline"
            }
        };
        fs::write(&path, &corrupt).unwrap();

        assert!(writer.check_available().is_ok());
        assert!(!home.is_cancelled());
        let failure = log.quiesce(QuiesceReason::Aborted).unwrap_err();
        assert!(matches!(
            failure.failure(),
            RecordingFailure::Recording {
                stage: RecordingStage::ReadEvidence,
                ..
            }
        ));
        let error = failure.to_string();
        assert!(error.contains(expected), "{error}");
        assert!(home.is_cancelled());
        assert_eq!(writer.check_available().unwrap_err().to_string(), error);
        assert_eq!(log.context().pending_calls().collect::<Vec<_>>(), IDS);
        assert!(log.context().in_flight().is_some());
        assert_eq!(fs::read(&path).unwrap(), corrupt);

        fs::write(&path, &intact).unwrap();
        assert_eq!(
            log.quiesce(QuiesceReason::Aborted).unwrap_err().to_string(),
            error
        );
        assert_eq!(fs::read(&path).unwrap(), intact);
    }
}

#[test]
fn reopen_never_invents_a_verdict_target_for_a_malformed_dispatch_line() {
    for misplaced in [false, true] {
        let sessions = sessions_root("malformed-dispatch");
        let log = batch(&sessions);
        let dispatch = Transcript::ToolDispatched { id: "a".into() }.into();
        let line = if misplaced {
            NonEmpty {
                first: Display::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd: "pwd".into(),
                    summary: Some("working".into()),
                }
                .into(),
                rest: vec![dispatch],
            }
        } else {
            NonEmpty::one(dispatch)
        };
        let commit = log.record_emitter().commit(line).unwrap().number();
        let path = record_path(&log);
        let mut before = fs::read(&path).unwrap();
        before.extend_from_slice(b"{torn");
        fs::write(&path, &before).unwrap();
        drop(log);

        let error = AgentLog::reopen(
            &sessions,
            AgentId::new(0),
            &Selected::for_test("model"),
            false,
            "",
            1,
        )
        .err()
        .expect("a malformed dispatch does not open a resumable call");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains(&format!("commit {commit} must contain")),
            "{error}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!path.with_extension("jsonl.crash").exists());
    }
}
