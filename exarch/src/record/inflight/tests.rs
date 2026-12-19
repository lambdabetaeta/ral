use super::*;
use crate::card::Diff;
use crate::record::{Forensic, NonEmpty};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Observation, Observed, Read};

fn read(path: &str) -> Record {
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

fn change(path: &str, outcome: WriteOutcome, diff: Option<Diff>) -> Record {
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

fn desk(verb: &str, subject: &str, failed: bool) -> Record {
    Display::HarnessCall {
        verb: verb.into(),
        subject: Some(subject.into()),
        payload: "not an outcome".into(),
        failed,
    }
    .into()
}

fn evidence(number: u64, records: impl IntoIterator<Item = Record>) -> Commit {
    Commit::placeholder(number, NonEmpty::collect(records).unwrap())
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
        desk("write", "paper", false),
        desk("read", "private", true),
    ];
    let answer = in_flight_answer(std::iter::once(Ok(evidence(1, records))), false).unwrap();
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
            "- `write 'paper'`: requested\n",
            "- `read 'private'`: refused\n",
            "[EXARCH // nothing else of this call was recorded.]"
        )
    );
}

#[test]
fn interrupted_evidence_caps_observations_and_changes_together_but_not_desk_rows() {
    let first = evidence(1, (0..39).map(|n| read(&format!("witness-{n}"))));
    let second = evidence(
        2,
        [
            change("last", WriteOutcome::Committed, None),
            read("omitted-witness"),
            desk("write", "paper", false),
        ],
    );
    let answer = in_flight_answer([Ok(first), Ok(second)].into_iter(), true).unwrap();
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
            "- `write 'paper'`: requested",
            "… and 1 more",
            "[EXARCH // nothing else of this call was recorded.]",
        ]
    );
}

#[test]
fn interrupted_evidence_without_witnesses_says_no_effect_was_recorded() {
    let records = [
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
    let answer = in_flight_answer(std::iter::once(Ok(evidence(1, records))), true).unwrap();
    assert_eq!(
        answer,
        concat!(
            "[EXARCH // exarch stopped after this call was dispatched: it may have run in part, and processes it started may still be running.]\n",
            "[EXARCH // it recorded no effect before the stop.]"
        )
    );
}
