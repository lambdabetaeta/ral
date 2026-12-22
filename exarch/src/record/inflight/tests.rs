use super::*;
use crate::card::Diff;
use crate::record::{
    Authored, Birth, BirthKind, Forensic, LocalRow, LocalTranscript, NonEmpty, Presentation,
    RECORD, Selected, Seq, Started, commit_line, parse_line,
};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Observation, Observed, Read};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use ral_core::protocol::RecordedGrants;
use std::io::{Seek as _, SeekFrom, Write as _};

fn read(path: &str) -> Presentation {
    Display::Observation {
        value: Observation {
            site: ral_core::test_helper::site(),
            start: 0,
            end: 0,
            principal: None,
            what: Observed::Read(Read { path: path.into() }),
        }
        .encode(),
        deferred: false,
    }
    .into()
}

fn change(path: &str, outcome: WriteOutcome, diff: Option<Diff>) -> Presentation {
    Display::Change {
        change: Change {
            path: path.into(),
            outcome,
            diff,
        },
        deferred: false,
    }
    .into()
}

fn desk(verb: EnquiryAction, subject: &str, failed: bool) -> Presentation {
    Display::HarnessCall {
        verb,
        subject: Some(subject.into()),
        payload: "not an outcome".into(),
        failed,
    }
    .into()
}

const ACTOR: AgentId = AgentId::new(0);

/// `agent`'s presentation rows on a line of their own.
fn local(agent: AgentId, rows: impl IntoIterator<Item = Presentation>) -> Line {
    let rows = rows.into_iter().map(|row| LocalRow::Authored(row.into()));
    Line::Local {
        agent,
        rows: NonEmpty::collect(rows).expect("a line holds a row"),
    }
}

fn rows(records: impl IntoIterator<Item = Presentation>) -> Line {
    local(ACTOR, records)
}

fn answer(lines: impl IntoIterator<Item = Line>, restarted: bool) -> String {
    let dir = OwnDir::for_test("in-flight").unwrap();
    let dispatch = Line::Local {
        agent: ACTOR,
        rows: NonEmpty::one(LocalRow::Authored(Authored::Transcript(
            LocalTranscript::ToolDispatched { id: "run".into() },
        ))),
    };
    let seal = |line: Line| {
        let mut bytes = commit_line(&line);
        let (sum, _) = parse_line(&bytes).expect("a written line unseals");
        bytes.push(b'\n');
        (sum, bytes)
    };
    let (sum, head) = seal(dispatch);
    let locus = Locus {
        seq: Seq::new(1, 0),
        bytes: 0..head.len() as u64,
        sum,
    };
    let mut file = dir.publish(RECORD, &head, Visibility::Private).unwrap();
    let mut end = Cursor {
        commit: 1,
        end: head.len() as u64,
    };
    let _ = file.seek(SeekFrom::End(0)).unwrap();
    for (_, line) in lines.into_iter().map(seal) {
        file.write_all(&line).unwrap();
        end.commit += 1;
        end.end += line.len() as u64;
    }
    evidence(
        &mut file,
        &dir.path().join(RECORD),
        end,
        &BTreeMap::from([(ACTOR, locus)]),
        restarted,
    )
    .unwrap()
    .remove(&ACTOR)
    .unwrap()
}

#[test]
fn interrupted_evidence_keeps_repeated_observations_and_names_each_write_outcome() {
    let records = [
        read("readme"),
        read("readme"),
        change(
            "edited\r\nfile",
            WriteOutcome::Committed,
            Some(Diff::between("old\n", "new\nadded\n")),
        ),
        change("opaque", WriteOutcome::Committed, None),
        change("aborted", WriteOutcome::Aborted, None),
        change("failed", WriteOutcome::Failed, None),
        desk(EnquiryAction::Schedule, "paper", false),
        desk(EnquiryAction::Message, "private", true),
    ];
    let answer = answer([rows(records)], false);
    assert_eq!(
        answer,
        concat!(
            "[EXARCH // the deliberation faulted after this call was dispatched: it may have run in part, and processes it started may still be running. Witnessed before the stop:]\n",
            "- read readme\n",
            "- read readme\n",
            "- edited\\r\\nfile: +2 −1\n",
            "- opaque: written\n",
            "- aborted: write aborted\n",
            "- failed: write failed\n",
            "- armed the wakeup 'paper'\n",
            "- refused `message` 'private'\n",
            "[EXARCH // nothing else of this call was recorded.]"
        )
    );
}

#[test]
fn interrupted_evidence_caps_observations_and_changes_together_but_not_desk_rows() {
    let first = rows((0..39).map(|n| read(&format!("witness-{n}"))));
    let second = rows([
        change("last", WriteOutcome::Committed, None),
        read("omitted-witness"),
        desk(EnquiryAction::Schedule, "paper", false),
    ]);
    let answer = answer([first, second], true);
    let lines: Vec<_> = answer.lines().collect();
    assert_eq!(lines.len(), 44);
    assert!(lines[0].starts_with("[EXARCH // exarch stopped"));
    for n in 0..39 {
        assert_eq!(lines[n + 1], format!("- read witness-{n}"));
    }
    assert_eq!(
        &lines[40..],
        [
            "- last: written",
            "- armed the wakeup 'paper'",
            "… and 1 more",
            "[EXARCH // nothing else of this call was recorded.]",
        ]
    );
}

#[test]
fn interrupted_evidence_without_witnesses_says_no_effect_was_recorded() {
    let records: [Presentation; 3] = [
        Display::Observation {
            value: FOValue::Unit,
            deferred: false,
        }
        .into(),
        Display::ToolCall {
            tool: "ral".into(),
            cmd: "pwd".into(),
            summary: Some("not evidence".into()),
        }
        .into(),
        Forensic::Error {
            text: "not a witness".into(),
        }
        .into(),
    ];
    let answer = answer([rows(records)], true);
    assert_eq!(
        answer,
        concat!(
            "[EXARCH // exarch stopped after this call was dispatched: it may have run in part, and processes it started may still be running.]\n",
            "[EXARCH // it recorded no effect before the stop.]"
        )
    );
}

#[test]
fn evidence_uses_the_birth_on_its_line_and_ignores_sibling_rows() {
    let child = AgentId::new(23);
    let sibling = AgentId::new(9);
    let birth = Line::Decision(Decision::Birth(Birth {
        child,
        actor: ACTOR,
        started: Started {
            name: "newborn".into(),
            selected: Selected::for_test("test"),
            grants: RecordedGrants::default(),
        },
        kind: BirthKind::Helper {
            task: "task".into(),
            inherited: None,
        },
        system: "system".into(),
        rows: vec![desk(EnquiryAction::Spawn, "newborn", false)],
    }));
    let evidence = answer(
        [
            local(sibling, [read("not the actor's observation")]),
            birth,
            local(sibling, [desk(EnquiryAction::Message, "irrelevant", false)]),
            rows([
                desk(EnquiryAction::Pin, "key", false),
                desk(EnquiryAction::Reply, "", false),
            ]),
        ],
        true,
    );
    assert!(evidence.contains("started agent 'newborn' (agent 23)"));
    assert!(evidence.contains("set pin 'key' (not restored after restart)"));
    assert!(evidence.contains("staged your reply (not restored after restart)"));
    assert!(!evidence.contains("observation") && !evidence.contains("irrelevant"));
}
