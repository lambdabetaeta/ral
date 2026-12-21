use super::*;
use crate::record::{Control, Display, Status, Transcript};
use ral_core::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};

fn row(text: &str) -> Record {
    Record::Transcript(Transcript::System { text: text.into() })
}

fn encoded(at: u64, entries: &[(AgentId, Record)]) -> Vec<u8> {
    let (_, mut bytes) = seal(at, entries.iter().map(|(agent, record)| (*agent, record))).unwrap();
    bytes.push(b'\n');
    bytes
}

#[test]
fn projection_keeps_first_appearance_global_loci_and_the_previous_touch() {
    let root = AgentId::new(0);
    let child = AgentId::new(4);
    let one = encoded(29, &[(root, row("root"))]);
    let two = encoded(
        11,
        &[
            (child, row("first")),
            (root, row("second")),
            (child, row("third")),
        ],
    );
    let bytes = [one.clone(), two].concat();
    let mut lines = read_lines(
        io::Cursor::new(&bytes),
        Path::new(RECORD),
        Cursor::start(),
        bytes.len() as u64,
    )
    .unwrap();
    let first = lines.next().unwrap().unwrap();
    assert_eq!(
        first.cursor(),
        Cursor {
            commit: 1,
            end: one.len() as u64
        }
    );
    let mut forest = Forest::default();
    forest.install(BTreeMap::from([(
        root,
        super::super::forest::Node {
            lineage: super::super::Lineage::Found { resumable: true },
            root,
            birth: 1,
            last: 1,
            epoch: 1,
            end: End::Open,
        },
    )]));
    let second = lines.next().unwrap().unwrap();
    let end = second.cursor().end;
    let slices = second.project(&forest);
    assert_eq!((slices.first.agent(), slices.first.prev()), (child, 0));
    assert_eq!((slices.rest[0].agent(), slices.rest[0].prev()), (root, 1));
    assert_eq!(slices.first.records().rest[0].locus().seq(), Seq::new(2, 2));
    assert_eq!(slices.rest[0].records().first.locus().seq(), Seq::new(2, 1));
    assert_eq!(slices.first.bytes(), one.len() as u64..end);
    assert_eq!(slices.first.at_unix_ms(), 11);
    assert!(lines.next().is_none());
}

#[test]
fn a_deep_reply_round_trips_through_a_physical_line() {
    on_a_small_stack(|| {
        let reply = deep_list(DEPTH);
        let bytes = encoded(
            10,
            &[(
                AgentId::new(2),
                Record::Control(Control::Status {
                    status: Status::Replied(reply.clone()),
                }),
            )],
        );
        let line =
            Line::parse(5, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap()).unwrap();
        assert!(
            matches!(line.records().first.value(), Record::Control(Control::Status { status: Status::Replied(back) }) if back == &reply)
        );
        assert_eq!(line.records().first.agent(), AgentId::new(2));
    });
}

#[test]
fn a_large_observation_round_trips_in_compact_wire_form() {
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::{AuditIo, Command, CommandOrigin, Observation, Observed};

    let bytes: Vec<u8> = (0..=255).cycle().take(1024 * 1024).collect();
    let observation = Observation::instant(
        ral_core::test_helper::site(),
        None,
        Observed::Command(Command::new(
            "producer",
            [],
            0,
            CommandOrigin::External,
            AuditIo {
                stdout: ral_core::Retained {
                    total: 2 * bytes.len() as u64,
                    bytes,
                },
                ..AuditIo::default()
            },
            None,
        )),
    );
    let bytes = encoded(
        0,
        &[(
            AgentId::new(0),
            Record::Display(Display::Observation {
                value: observation.clone().encode(),
                deferred: false,
            }),
        )],
    );
    assert!(bytes.len() < 1_400_000);
    let line = Line::parse(1, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap()).unwrap();
    let Record::Display(Display::Observation {
        value,
        deferred: false,
    }) = line.records().first.value()
    else {
        panic!("expected the recorded observation");
    };
    assert_eq!(Observation::decode(value).unwrap(), observation);
}

#[test]
fn the_seal_covers_original_body_bytes_not_a_reencoding() {
    let body = br#"{ "records" : [ {"agent":0,"record":{"Forensic":{"error":{"text":"\u0062ravo"}}}} ], "at_unix_ms" : 18446744073709551615 }"#;
    let bytes = raw::sealed_fixture(body);
    let sealed = unseal(&bytes).unwrap();
    assert_eq!(sealed.body().source(), body);
    assert_eq!(sealed.sum, Sum::of(body));
    let line = Line::decode(&sealed, 1, 0..bytes.len() as u64).unwrap();
    let key = &line.records().first;
    let (normalized, _) = seal(key.at_unix_ms(), [(key.agent(), key.value())]).unwrap();
    assert_ne!(key.locus().sum(), normalized);
    assert!(matches!(key.value(), Record::Forensic(Forensic::Error { text }) if text == "bravo"));
}

#[test]
fn syntax_envelope_sum_and_records_refuse_in_that_order() {
    let fault = |bytes: &[u8]| Line::parse(1, 0..0, bytes).unwrap_err();
    assert!(matches!(
        fault(br#"{"sum":false,"commit":[}"#),
        Unsealed::Syntax(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":"wrong","commit":false,"extra":0}"#),
        Unsealed::Shape(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":false,"commit":false}"#),
        Unsealed::Shape(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":"wrong","commit":false}"#),
        Unsealed::Sum { .. }
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(b"false")),
        Unsealed::Records(_)
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(br#"{"at_unix_ms":0,"records":[]}"#)),
        Unsealed::Records(_)
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(
            br#"{"at_unix_ms":0,"records":[{"Control":"job_opened"}]}"#
        )),
        Unsealed::Records(_)
    ));
}

#[test]
fn only_a_fragment_at_the_measured_end_can_be_a_short_read_tear() {
    let one = encoded(0, &[(AgentId::new(0), row("root"))]);
    let mut bytes = one.clone();
    bytes.extend_from_slice(br#"{"sum":"partial"#);
    for (extra, tear) in [(0, true), (1, false)] {
        let mut scan = read_lines(
            io::Cursor::new(&bytes),
            Path::new(RECORD),
            Cursor::start(),
            bytes.len() as u64 + extra,
        )
        .unwrap();
        assert!(scan.next().unwrap().is_ok());
        let refusal = scan.next().unwrap().unwrap_err();
        assert_eq!(refusal.is_tear(), tear);
        assert_eq!(refusal.bytes, one.len() as u64..bytes.len() as u64);
        assert!(scan.next().is_none());
    }
}

#[test]
fn locus_reading_checks_the_global_slot_agent_kind_and_both_seals() {
    let dir = OwnDir::for_test("locus-agents").unwrap();
    let path = dir.path().join(RECORD);
    let root = AgentId::new(0);
    let helper = AgentId::new(1);
    let bytes = encoded(
        0,
        &[
            (root, row("root")),
            (helper, row("helper")),
            (root, Forensic::Cancelled.into()),
        ],
    );
    let line = Line::parse(1, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let mut reader = LocusReader::new(File::open(&path).unwrap());
    let [child, forensic] = line.records().rest.as_slice() else {
        panic!("line fixture");
    };
    assert_eq!(
        reader.record(helper, child.locus()).unwrap().locus(),
        child.locus()
    );
    assert!(matches!(
        reader.record(root, child.locus()),
        Err(RecordReadFailure::LocusAgentMismatch { .. })
    ));
    assert!(matches!(
        reader.record(root, forensic.locus()),
        Err(RecordReadFailure::NonTranscriptRecord)
    ));
    let bad_index = Locus {
        seq: Seq::new(1, 9),
        ..child.locus().clone()
    };
    assert!(matches!(
        reader.record(helper, &bad_index),
        Err(RecordReadFailure::MissingLocusRecord { .. })
    ));
    let stale = Locus {
        sum: Sum::of(b"different"),
        ..child.locus().clone()
    };
    assert!(matches!(
        reader.record(helper, &stale),
        Err(RecordReadFailure::LocusSealMismatch(_))
    ));
}

#[test]
fn a_locus_cannot_report_a_body_refusal_for_another_seal() {
    let dir = OwnDir::for_test("locus-foreign").unwrap();
    let path = dir.path().join(RECORD);
    let mut bytes = raw::sealed_fixture(br#"{"at_unix_ms":0,"records":[]}"#);
    let sum = unseal(&bytes).unwrap().sum;
    bytes.push(b'\n');
    let locus = Locus {
        seq: Seq::new(1, 0),
        bytes: 0..bytes.len() as u64,
        sum,
    };
    std::fs::write(&path, bytes).unwrap();
    let mut reader = LocusReader::new(File::open(&path).unwrap());
    let root = AgentId::new(0);
    assert!(matches!(
        reader.record(root, &locus),
        Err(RecordReadFailure::Line {
            cause: RecordLineFailure::InvalidRecords(_),
            ..
        })
    ));
    let stale = Locus {
        sum: Sum::of(b"different"),
        ..locus
    };
    assert!(matches!(
        reader.record(root, &stale),
        Err(RecordReadFailure::LocusSealMismatch(_))
    ));
}
