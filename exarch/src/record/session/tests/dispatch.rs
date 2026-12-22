use super::*;
use crate::card::{Card, Change, Effect, Landed, Mark};
use crate::failure::{RecordingFailure, RecordingStage};
use crate::record::{BlockKind, Blocks, Burst, Cursor, Presentation};
use genai::chat::ToolResponse;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Observation, Observed, Read, WriteOutcome};
use serde_json::to_value;

const IDS: [&str; 3] = ["a", "b", "c"];
const FIRST_RESULT: &str = "a actually finished\nwith this exact text\n";

fn assistant_batch() -> ChatMessage {
    ChatMessage::assistant(IDS.map(tool_call).to_vec())
}

fn batch() -> AgentLog {
    let mut log = fresh_root();
    log.append_user("run the batch".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(assistant_batch(), None).unwrap();
    log
}

fn assert_line(commit: &Commit, expected: &[Record]) {
    assert_eq!(
        to_value(commit.values()).unwrap(),
        to_value(expected).unwrap(),
        "commit {}",
        commit.number()
    );
}

fn begin(log: &mut AgentLog, id: &str) -> BlockId {
    log.begin_for_test(id.into(), "pwd".into(), format!("run {id}"))
        .unwrap();
    let lines = commits(log.seam());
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
    log.seam().emit(change(path, false)).unwrap()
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
    assert_eq!(&survey(context)[..2], [(1, 1), (2, 2)]);
    let expected = [ChatMessage::user("run the batch"), assistant_batch()]
        .into_iter()
        .chain(
            IDS.into_iter()
                .zip(answers)
                .map(|(id, text)| ChatMessage::from(ToolResponse::new(id, text))),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        to_value(&context.rendered()[..expected.len()]).unwrap(),
        to_value(expected).unwrap()
    );
}

fn assert_resume_line(commit: &Commit) {
    assert!(matches!(commit.values().as_slice(),
        [Record::Control(Control::SessionResumed { interrupted: false, imported }),
         Record::Transcript(Transcript::Import { .. })] if imported.is_empty()));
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
        let mut log = batch();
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
                        commits(log.seam()).last().unwrap(),
                        [("a", FIRST_RESULT)],
                        Some((dispatched.take().unwrap(), false)),
                    );
                }
                TearCompletionA => {
                    log.seam().fail_after(TEAR_AT);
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
        let written = scanned(log.context().run_dir()).written;
        let sealed_end = usize::try_from(written.end).unwrap();
        let (sealed, tail) = before.split_at(sealed_end);
        assert_eq!(tail.len(), if torn { TEAR_AT } else { 0 });
        let resumed_log = recover_root(&log);
        let after = fs::read(&path).unwrap();
        assert!(
            after.starts_with(sealed),
            "cut {steps:?} changed its sealed prefix"
        );
        let quarantine = path.with_extension("jsonl.crash");
        if torn {
            assert_eq!(
                fs::read(quarantine.join(sealed_end.to_string())).unwrap(),
                tail
            );
        } else {
            assert!(!quarantine.exists());
        }
        let resumed = commits(resumed_log.seam());
        let [repair, resume] = &resumed[usize::try_from(written.commit).unwrap()..] else {
            panic!("cut {steps:?} must append one repair and one resume");
        };
        let already_answered = usize::from(steps.iter().any(|step| matches!(step, CompleteA)));
        assert_answers_line(
            repair,
            IDS.into_iter().zip(answers).skip(already_answered),
            dispatched.map(|call| (call, true)),
        );
        assert_resume_line(resume);
        assert_settled(&resumed_log, answers);

        let again = recover_root(&resumed_log);
        assert_eq!(fs::read(&path).unwrap(), after);
        assert_eq!(commits(again.seam()).len(), resumed.len());
        assert_settled(&again, answers);
    }
}

#[test]
fn live_abort_and_restart_partition_the_same_batch_with_only_the_stop_wording_changed() {
    let mut live = batch();
    let a = begin(&mut live, "a");
    drop(witness(&live, "a.txt"));
    live.complete_tool_call(result("a", FIRST_RESULT), false)
        .unwrap();
    let b = begin(&mut live, "b");
    let emitter = live.seam();
    let syncs = emitter.sync_count();
    drop(witness(&live, "b.txt"));
    let seen = emitter.emit(read("seen.txt", false)).unwrap();
    let worker: NonEmpty<Presentation> = NonEmpty {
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
    let (synced, lines) = emitter
        .reader()
        .since(Some(Cursor::before(seen.locus())), 0, None)
        .unwrap();
    let lines: Vec<_> = lines.map(|line| line.unwrap().1.unwrap()).collect();
    let [foreground, background] = lines.as_slice() else {
        panic!("the worker batch is one line after the foreground read");
    };
    assert_eq!(foreground.records().first.locus(), seen.locus());
    assert_line(
        background,
        &worker.into_iter().map(Record::from).collect::<Vec<_>>(),
    );
    assert!(foreground.number() > synced && background.number() > synced);
    drop(emitter.emit(read("seen.txt", false)).unwrap());
    drop(emitter.emit(read("later.txt", false)).unwrap());
    drop(witness(&live, "b-after.txt"));
    assert_eq!(emitter.sync_count(), syncs);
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
    let published = commits(live.seam());
    assert_answers_line(
        published.last().unwrap(),
        [("b", faulted.as_str()), ("c", UNRUN_TOOL_CALL)],
        Some((b, true)),
    );
    let mut blocks = Blocks::<()>::default();
    for record in published.iter().flat_map(Commit::records) {
        drop(blocks.try_step(record).unwrap());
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
    let fold = |tree: &ValidatedTree, id| {
        let snapshot = tree.snapshot(id).unwrap();
        let mut blocks = Blocks::<()>::default();
        for record in snapshot.records().unwrap() {
            drop(blocks.try_step(&record.unwrap()).unwrap());
        }
        blocks
    };
    let tree = scanned(live.context().run_dir());
    let live_rows = published
        .iter()
        .flat_map(Commit::records)
        .map(|r| r.locus().clone())
        .collect::<Vec<_>>();
    let snapshot = tree.snapshot(live.id()).unwrap();
    assert_eq!(
        snapshot
            .records()
            .unwrap()
            .map(|r| r.unwrap().locus().clone())
            .collect::<Vec<_>>(),
        live_rows
    );
    assert_display(&fold(&tree, live.id()), &faulted);

    let dir = fixture_dir("dispatch-cut-image");
    drop(
        dir.publish(RECORD, &cut, ral_core::path::Visibility::Private)
            .unwrap(),
    );
    let mut tree = scanned(&dir);
    let plan = admit(&mut tree, options(None)).unwrap();
    let (run, mut agents) = reconcile_tree(&dir, tree, &plan, &BTreeMap::new());
    let root = agents.remove(&live.id()).unwrap();
    let restarted =
        AgentLog::recovered(run.emitter(live.id()), &root.started, root.context.unwrap());
    let stopped = interrupted("exarch stopped", &witnesses);
    assert_settled(&restarted, [FIRST_RESULT, &stopped, UNRUN_TOOL_CALL]);
    assert_display(&fold(&scanned(&dir), restarted.id()), &stopped);
}

#[test]
fn a_live_evidence_read_failure_latches_the_writer_without_appending_repair() {
    let mut log = batch();
    begin(&mut log, "a");
    drop(witness(&log, "first.txt"));
    drop(witness(&log, "unreadable.txt"));
    let home = log.fixture.as_ref().unwrap().1.clone();
    let path = record_path(&log);
    let intact = fs::read(&path).unwrap();
    let mut corrupt = intact.clone();
    assert_eq!(corrupt.pop(), Some(b'\n'));
    fs::write(&path, &corrupt).unwrap();

    assert!(log.seam().check_available().is_ok());
    assert!(!home.is_cancelled());
    let failure = log.quiesce(QuiesceReason::Aborted).unwrap_err();
    assert!(matches!(
        failure.failure(),
        RecordingFailure::Recording {
            stage: RecordingStage::InterruptedCallEvidenceRead,
            ..
        }
    ));
    let error = failure.to_string();
    assert!(error.contains("terminating newline"), "{error}");
    assert!(home.is_cancelled());
    assert_eq!(log.seam().check_available().unwrap_err().to_string(), error);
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
