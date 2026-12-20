use super::Ending;
use super::*;
use crate::authority::policy::GrantStack;
use crate::data::datum::{record_map, tag};
use crate::data::json;
use crate::environ::Reserved;
use crate::error::Error;
use crate::fact::*;
use crate::io::terminal::{InteractiveMode, TerminalState};
use crate::io::{Captured, Retained, Streams};
use crate::path::EnginePath;
use crate::process::RootCause;
use crate::source::CallSite;
use crate::test_helper::deep::{DEPTH, deep_list, deep_mixed, on_a_small_stack};
use crate::test_helper::{decode_error, json_refusal, reason_families, round_trip, with_field};
use std::fmt::Debug;
use std::time::Duration;

/// The transport steps into a map's `index`th entry's value.
fn entry(index: u64) -> Vec<Projection> {
    vec![
        Projection::Payload("map".into()),
        Projection::Field("entries".into()),
        Projection::Index(Count::from_u64(index)),
        Projection::Index(Count::from_u64(1)),
    ]
}

fn list_item(index: u64) -> Vec<Projection> {
    vec![
        Projection::Payload("list".into()),
        Projection::Field("items".into()),
        Projection::Index(Count::from_u64(index)),
    ]
}

fn variant_payload() -> Vec<Projection> {
    vec![
        Projection::Payload("variant".into()),
        Projection::Field("payload".into()),
    ]
}

fn leaf(kind: &str) -> Vec<Projection> {
    vec![
        Projection::Payload(kind.into()),
        Projection::Field("value".into()),
    ]
}

fn attach() -> Attach {
    Attach::new(
        "test",
        EnginePath::Host("work".into()),
        EnginePath::Host("home".into()),
    )
}

fn run() -> Run {
    Run::captured(
        Program::Hook {
            name: HookName::session("hook"),
            args: vec![FOValue::Map {
                entries: vec![
                    ("same".into(), FOValue::Int { value: 1 }),
                    ("same".into(), FOValue::Int { value: 2 }),
                ]
                .into(),
            }],
        },
        crate::source::SourceOrigin::named("<wire>"),
    )
}

fn ran(ending: Ending) -> Ran {
    Ran {
        ending,
        rendered: "report text".into(),
        single_command: false,
        captured: Some(Captured::default()),
        trail: vec![FOValue::Bytes {
            value: vec![0, 255],
        }],
    }
}

fn wire(reason: Reason) -> WireError {
    WireError::from(
        Error::new(reason)
            .with_context("inner")
            .with_context("outer")
            .with_hints(["first", "second", "first", ""]),
    )
}

#[test]
fn every_report_arm_round_trips_and_exits_on_its_code() {
    let trail = vec![FOValue::Int { value: 3 }];
    for (report, code) in [
        (
            Report::Ran(ran(Ending::Stopped(CancelCause::TimedOut))),
            124,
        ),
        (Report::Ran(ran(Ending::Exited(3))), 3),
        (
            Report::Ran(ran(Ending::Panic("boom".into()))),
            crate::fact::PANIC_CODE,
        ),
        (
            Report::Static {
                rendered: "Error: boom\n".into(),
                status: NonZeroU8::MIN,
                trail: trail.clone(),
            },
            1,
        ),
        (Report::Checked { trail }, 0),
        (
            Report::Faulted {
                rendered: "Error: boom\n".into(),
                status: NonZeroU8::new(crate::fact::PANIC_CODE).unwrap(),
            },
            crate::fact::PANIC_CODE,
        ),
    ] {
        assert_eq!(report.code(), code);
        round_trip(&report);
    }
}

#[test]
fn every_reason_family_keeps_reason_description_code_and_ordered_report_facts() {
    for reason in reason_families() {
        for context in [None, Some(String::new()), Some("outer: inner".into())] {
            let refusal = WireError {
                reason: reason.clone(),
                context,
                hints: vec!["one".into(), "two".into(), "one".into(), String::new()],
            };
            round_trip(&refusal);
            let error = refusal.clone().into_error();
            assert_eq!(error.reason, reason);
            assert_eq!(error.describe(), reason.describe());
            assert_eq!(error.reason.advice(), reason.advice());
            assert_eq!(error.failure_code(), reason.failure_code());
            assert_eq!(error.context(), refusal.context.as_deref());
            assert_eq!(
                error
                    .hints()
                    .iter()
                    .map(AsRef::as_ref)
                    .collect::<Vec<&str>>(),
                ["one", "two", "one", ""]
            );
            assert_eq!(WireError::from(error), refusal);
        }
    }
}

#[test]
fn wire_normalization_discards_only_host_provenance_witness_and_unwind() {
    let mut error = Error::new(Reason::State(Box::new(StateFailure::NoEnquiryHandler)))
        .with_context("enquire")
        .with_hints(["first", "second"])
        .with_witness(Some(crate::source::Span::new(
            crate::source::FileId::DUMMY,
            0,
            1,
        )))
        .abandoning_tail()
        .discarded(17);
    error.provenance = Some(crate::error::Provenance::live(
        "host",
        crate::source::Span::new(crate::source::FileId::DUMMY, 0, 1),
    ));
    let back = WireError::from(error.clone()).into_error();
    assert_eq!(back.reason, error.reason);
    assert_eq!(back.context(), error.context());
    assert_eq!(back.hints(), error.hints());
    assert!(back.provenance.is_none());
    assert!(back.witness().is_none());
    assert_eq!(back.unwound(), crate::error::Unwound::default());
    let message = back.to_string();
    assert_eq!(WireError::from(back).message(), message);
}

#[test]
fn a_wire_error_is_exactly_its_reason_context_and_hints() {
    let timed_out = tag("timed-out", None);
    let record = |entries: Vec<(&str, FOValue)>| FOValue::Map {
        entries: entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    };
    let hints = || Vec::<String>::new().encode();
    assert_eq!(
        decode_error::<WireError>(&record(vec![("message", "old".to_owned().encode())])),
        DecodeFailure::new(DecodeCause::UnknownField {
            field: "message".into(),
            offered: vec!["reason".into(), "context".into(), "hints".into()],
        })
    );
    assert_eq!(
        decode_error::<WireError>(&record(vec![
            ("reason", timed_out.clone()),
            ("reason", timed_out.clone()),
        ])),
        DecodeFailure::new(DecodeCause::DuplicateField("reason".into()))
    );
    assert_eq!(
        decode_error::<WireError>(&record(vec![
            ("reason", timed_out.clone()),
            ("context", None::<String>.encode()),
        ])),
        DecodeFailure::new(DecodeCause::MissingField("hints".into()))
    );
    let explicit_unit = FOValue::Variant {
        label: "timed-out".into(),
        payload: Some(FOValue::Unit.into()),
    };
    for reason in [timed_out, explicit_unit] {
        let value = record(vec![
            ("reason", reason),
            ("context", None::<String>.encode()),
            ("hints", hints()),
        ]);
        assert_eq!(
            WireError::decode(&value),
            Ok(WireError {
                reason: Reason::TimedOut,
                context: None,
                hints: vec![]
            })
        );
    }
}

#[test]
fn malformed_reason_retains_logical_datum_paths() {
    let reason = tag(
        "state",
        Some(tag(
            "depth",
            Some(FOValue::Map {
                entries: vec![
                    ("kind".into(), tag("eval-stack", None)),
                    (
                        "limit".into(),
                        FOValue::Map {
                            entries: vec![
                                ("high".into(), FOValue::Int { value: -1 }),
                                ("low".into(), FOValue::Int { value: 0 }),
                            ]
                            .into(),
                        },
                    ),
                ]
                .into(),
            }),
        )),
    );
    let answer = tag(
        "err",
        Some(record_map(vec![
            ("reason".into(), reason),
            ("context".into(), None::<String>.encode()),
            ("hints".into(), Vec::<String>::new().encode()),
        ])),
    );
    let frame = tag(
        "answer",
        Some(record_map(vec![
            ("id".into(), EnquiryId(7).encode()),
            ("answer".into(), answer),
        ])),
    );
    let error = json_refusal::<Frame>(&json::to_datum_vec(frame));
    assert_eq!(
        error.path,
        [
            Projection::Payload("answer".into()),
            Projection::Field("answer".into()),
            Projection::Payload("err".into()),
            Projection::Field("reason".into()),
            Projection::Payload("state".into()),
            Projection::Payload("depth".into()),
            Projection::Field("limit".into()),
            Projection::Field("high".into()),
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::IntegerRange {
            value: -1,
            target: DecodeIntegerTarget::U32
        }
    );
}

#[test]
fn duplicate_reason_fields_survive_the_transport_until_datum_validation() {
    let mut value = Process {
        program: "sh".into(),
        failure: Failure::NotFound,
    }
    .encode();
    let FOValue::Map { entries } = &mut value else {
        panic!("record")
    };
    entries.push(("program".into(), "duplicate".to_owned().encode()));
    let wire_error = record_map(vec![
        ("reason".into(), tag("process", Some(value))),
        ("context".into(), None::<String>.encode()),
        ("hints".into(), Vec::<String>::new().encode()),
    ]);
    let error = json_refusal::<WireError>(&json::to_datum_vec(wire_error));
    assert_eq!(
        error.path,
        [
            Projection::Field("reason".into()),
            Projection::Payload("process".into())
        ]
    );
    assert_eq!(*error.cause, DecodeCause::DuplicateField("program".into()));
}

#[test]
fn wire_errors_preserve_the_reason_without_host_provenance() {
    for reason in reason_families() {
        let record = ErrorFact::new(
            reason.clone(),
            "supplied-frame".into(),
            CallSite {
                script: "supplied.ral".into(),
                line: 12,
                col: 8,
            },
        );
        let report = Report::Ran(ran(Ending::Err(record.clone())));
        let Report::Ran(Ran {
            ending: Ending::Err(back),
            ..
        }) = round_trip(&report)
        else {
            panic!("err report")
        };
        assert_eq!(back, record);
        assert_eq!(back.reason(), &wire(reason.clone()).into_error().reason);
        assert_eq!(back.reason().describe(), reason.describe());
        assert_eq!(back.reason().advice(), reason.advice());
        assert_eq!(back.frame(), "supplied-frame");
        assert_eq!(back.site(), record.site());
        assert!(wire(reason).into_error().provenance.is_none());
    }
}

#[test]
fn the_wire_spelling_is_pinned() {
    let text = |frame: Frame| String::from_utf8(json::to_datum_vec(frame)).unwrap();
    assert_eq!(
        text(Frame::Ping(u64::MAX)),
        concat!(
            r#"{"variant":{"label":"ping","payload":{"map":{"entries":["#,
            r#"["high",{"int":{"value":4294967295}}],["low",{"int":{"value":4294967295}}]]}}}}"#,
        )
    );
    assert_eq!(
        text(Frame::Probe {
            id: DispatchId(1),
            probe: Probe::BindingCount
        }),
        concat!(
            r#"{"variant":{"label":"probe","payload":{"map":{"entries":["#,
            r#"["id",{"map":{"entries":[["high",{"int":{"value":0}}],["low",{"int":{"value":1}}]]}}],"#,
            r#"["probe",{"variant":{"label":"binding-count","payload":null}}]]}}}}"#,
        )
    );
}

/// Captured bytes are refused as every byte string is, in the transport.
#[test]
fn malformed_captured_bytes_are_refused_by_the_transport() {
    let report = Report::Ran(Ran {
        captured: Some(Streams {
            stdout: Retained {
                bytes: vec![1],
                total: 1,
            },
            stderr: Retained::default(),
        }),
        ..ran(Ending::Ok(FOValue::Unit))
    });
    let text = String::from_utf8(json::to_datum_vec(report))
        .unwrap()
        .replace(r#""AQ==""#, r#""!""#);
    let error = json_refusal::<Report>(text.as_bytes());
    assert_eq!(
        error.path,
        [
            variant_payload(),
            entry(0), // captured
            variant_payload(),
            entry(1), // stdout
            entry(0), // bytes
            leaf("bytes"),
        ]
        .concat()
    );
    assert!(matches!(*error.cause, DecodeCause::Base64(_)));
}

/// A malformed leaf in the second element of a hook's arguments or of a
/// report's trail is refused at its transport path.
#[test]
fn program_and_report_trail_keep_transport_paths() {
    let malformed = || vec![FOValue::Unit, FOValue::Bytes { value: vec![1] }];
    let hook = Run::captured(
        Program::Hook {
            name: HookName::session("hook"),
            args: malformed(),
        },
        crate::source::SourceOrigin::named("<wire>"),
    );
    let report = Report::Ran(Ran {
        trail: malformed(),
        ..ran(Ending::Ok(FOValue::Unit))
    });
    let spoil = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .unwrap()
            .replace(r#""AQ==""#, r#""!""#)
    };
    let error = json_refusal::<Run>(spoil(json::to_datum_vec(hook)).as_bytes());
    assert_eq!(
        error.path,
        [
            entry(4), // program
            variant_payload(),
            entry(0), // args
            list_item(1),
            leaf("bytes"),
        ]
        .concat()
    );
    assert!(matches!(*error.cause, DecodeCause::Base64(_)));
    let error = json_refusal::<Report>(spoil(json::to_datum_vec(report)).as_bytes());
    assert_eq!(
        error.path,
        [
            variant_payload(),
            entry(4), // trail
            list_item(1),
            leaf("bytes"),
        ]
        .concat()
    );
    assert!(matches!(*error.cause, DecodeCause::Base64(_)));
}

/// A kept prefix longer than its stream's total is refused, never read as
/// whole.
#[test]
fn a_capture_keeping_more_than_its_total_is_refused() {
    let captured = |bytes: &[u8], total| {
        Report::Ran(Ran {
            captured: Some(Streams {
                stdout: Retained {
                    bytes: bytes.to_vec(),
                    total,
                },
                stderr: Retained::default(),
            }),
            ..ran(Ending::Ok(FOValue::Unit))
        })
    };
    let error = decode_error::<Report>(&captured(b"hi", 1).encode());
    assert_eq!(
        error.path,
        [
            Projection::Payload("ran".into()),
            Projection::Field("captured".into()),
            Projection::Payload("some".into()),
            Projection::Field("stdout".into()),
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::CaptureOverrun {
            kept: 2u64.into(),
            total: 1u64.into(),
        }
    );
    assert_eq!(
        error.cause.describe(),
        "a capture keeps 2 bytes of its stream, which wrote only 1: a kept prefix is never longer than the total"
    );
    for total in [2, 3] {
        round_trip(&captured(b"hi", total));
    }
}

#[test]
fn every_frame_and_event_arm_round_trips() {
    let refusal = wire(Reason::Protocol(Box::new(
        ProtocolFailure::UnknownDefinition("test".into()),
    )));
    let frames = vec![
        Frame::Attach(attach()),
        Frame::Detach,
        Frame::Dispatch {
            id: DispatchId(u64::MAX),
            run: Box::new(run()),
        },
        Frame::Probe {
            id: DispatchId(1),
            probe: Probe::PathEntries("directory".into()),
        },
        Frame::Event {
            id: DispatchId(1),
            event: Event::Surface(FOValue::Unit),
        },
        Frame::Event {
            id: DispatchId(1),
            event: Event::Enquiry {
                id: EnquiryId(u64::MAX),
                request: FOValue::Bytes {
                    value: vec![0, 255],
                },
            },
        },
        Frame::Event {
            id: DispatchId(1),
            event: Event::Reading(Ok(FOValue::Unit)),
        },
        Frame::Event {
            id: DispatchId(1),
            event: Event::Reading(Err(ProbeFailure::Busy)),
        },
        Frame::Event {
            id: DispatchId(1),
            event: Event::Report(Report::Ran(ran(Ending::Ok(FOValue::Unit)))),
        },
        Frame::Session(SessionEvent::Attached),
        Frame::Session(SessionEvent::Ended),
        Frame::Session(SessionEvent::Refused(refusal.clone())),
        Frame::Session(SessionEvent::DeferredSurface(vec![FOValue::Unit])),
        Frame::Control(Control::Strike {
            dispatch: DispatchId(1),
            cause: CancelCause::TimedOut,
        }),
        Frame::Control(Control::End(RootCause::Cancelled)),
        Frame::Answer {
            id: EnquiryId(1),
            answer: Ok(FOValue::Unit),
        },
        Frame::Answer {
            id: EnquiryId(1),
            answer: Err(refusal),
        },
        Frame::Ping(u64::MAX),
        Frame::Pong(u64::MAX),
    ];
    for frame in &frames {
        round_trip(frame);
    }
}

#[test]
fn every_run_regime_and_terminal_snapshot_round_trips() {
    let terminal = TerminalState {
        startup_foreground: true,
        supports_ansi: true,
        truecolor: true,
        mode: InteractiveMode::Full,
        ..TerminalState::default()
    };
    let mut attach = attach();
    attach.engine.terminal = terminal;
    round_trip(&attach);
    for (io, access, stdin, trail, title) in [
        (
            RunIo::Inherit,
            RequestedTerminalAccess::Leased,
            RunStdin::Inherit,
            None,
            TitlePolicy::Optional,
        ),
        (
            RunIo::Capture,
            RequestedTerminalAccess::Denied,
            RunStdin::Empty,
            Some(CapturePolicy::Bytes),
            TitlePolicy::Required,
        ),
    ] {
        round_trip(&Run {
            io,
            terminal: access,
            stdin,
            trail,
            worker_title: title,
            worker_cap: Some(3),
            wall: Some(Duration::new(2, 5)),
            last: true,
            ..run()
        });
    }
    round_trip(&HookName::plugin("plugin", "hook"));
}

#[test]
fn malformed_frame_shape_tag_and_missing_fields_are_typed() {
    let dispatch = tag(
        "dispatch",
        Some(record_map(vec![("id".into(), DispatchId(1).encode())])),
    );
    assert_eq!(
        decode_error::<Frame>(&dispatch),
        DecodeFailure::new(DecodeCause::MissingField("run".into())).payload("dispatch")
    );
    assert_eq!(
        decode_error::<Frame>(&tag("attach", Some(record_map(vec![])))),
        DecodeFailure::new(DecodeCause::MissingField("engine".into())).payload("attach")
    );
    assert!(matches!(
        *decode_error::<Frame>(&tag("teleport", None)).cause,
        DecodeCause::UnknownTag { .. }
    ));
    assert!(matches!(
        *json_refusal::<Frame>(b"0").cause,
        DecodeCause::JsonShape { .. }
    ));
    assert!(matches!(
        json::from_datum_slice::<Frame>(b"{").unwrap_err(),
        JsonInputFailure::Syntax(_)
    ));
    let ping = tag(
        "ping",
        Some(with_field(
            Count::from(0u64).encode(),
            "low",
            (-1_i64).encode(),
        )),
    );
    assert_eq!(
        decode_error::<Frame>(&ping),
        DecodeFailure::new(DecodeCause::IntegerRange {
            value: -1,
            target: DecodeIntegerTarget::U32,
        })
        .field("low")
        .payload("ping")
    );
}

#[test]
fn bare_tags_supply_unit_only_to_payloads_that_accept_it() {
    assert_eq!(
        Ending::decode(&tag("ok", None)),
        Ok(Ending::Ok(FOValue::Unit))
    );
    assert_eq!(
        decode_error::<Ending>(&tag("err", None)),
        DecodeFailure::new(DecodeCause::MissingPayload("err".into()))
    );
}

#[test]
fn records_refuse_unknown_and_duplicate_fields() {
    let value = attach().encode();
    let mut unknown = value.clone();
    let FOValue::Map { entries } = &mut unknown else {
        panic!("record")
    };
    entries.push(("ignored".into(), FOValue::Unit));
    assert_eq!(
        decode_error::<Attach>(&unknown),
        DecodeFailure::new(DecodeCause::UnknownField {
            field: "ignored".into(),
            offered: vec!["engine".into(), "origin".into()],
        })
    );
    let mut duplicate = value;
    let FOValue::Map { entries } = &mut duplicate else {
        panic!("record")
    };
    entries.push(("engine".into(), FOValue::Unit));
    assert_eq!(
        decode_error::<Attach>(&duplicate),
        DecodeFailure::new(DecodeCause::DuplicateField("engine".into()))
    );
}

#[test]
fn fresh_session_env_refuses_reserved_and_duplicate_names() {
    let session = FreshSession::new(EnginePath::Host("work".into())).encode();
    let env = |entries: &[(&str, &str)]| FOValue::Map {
        entries: entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned().encode()))
            .collect(),
    };
    let error = decode_error::<FreshSession>(&with_field(
        session.clone(),
        "env",
        env(&[("PWD", "forbidden")]),
    ));
    assert_eq!(
        error.path,
        [
            Projection::Field("env".into()),
            Projection::Field("PWD".into())
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::ReservedEnvironment {
            name: "PWD".into(),
            reserved: Reserved::Pwd
        }
    );
    let duplicate = with_field(
        session.clone(),
        "env",
        env(&[("A", "first"), ("A", "last")]),
    );
    assert_eq!(
        decode_error::<FreshSession>(&duplicate),
        DecodeFailure::new(DecodeCause::DuplicateField("A".into())).field("env")
    );
    let session = with_field(session, "env", env(&[("A", "value")]));
    let back = FreshSession::decode(&with_field(session, "console", false.encode())).unwrap();
    assert!(!back.console);
    assert_eq!(back.env.get("A"), Some("value"));
}

/// A bad node is refused by the transport, wherever the frame holds data.
#[test]
fn finite_and_base64_leaves_are_refused_in_every_frame_data_slot() {
    let marker = || FOValue::String { value: "@@".into() };
    let id = DispatchId(1);
    let frames = [
        Frame::Answer {
            id: EnquiryId(1),
            answer: Ok(marker()),
        },
        Frame::Event {
            id,
            event: Event::Surface(marker()),
        },
        Frame::Event {
            id,
            event: Event::Enquiry {
                id: EnquiryId(1),
                request: marker(),
            },
        },
        Frame::Event {
            id,
            event: Event::Reading(Ok(marker())),
        },
        Frame::Session(SessionEvent::DeferredSurface(vec![FOValue::Unit, marker()])),
        Frame::Event {
            id,
            event: Event::Report(Report::Ran(Ran {
                trail: vec![marker()],
                ..ran(Ending::Ok(FOValue::Unit))
            })),
        },
    ];
    let nan = format!(r#"{{"float":{{"value":{}}}}}"#, f64::NAN.to_bits());
    for frame in frames {
        let text = String::from_utf8(json::to_datum_vec(frame)).unwrap();
        let spelled = r#"{"string":{"value":"@@"}}"#;
        assert_eq!(text.matches(spelled).count(), 1, "{text}");
        let error = json_refusal::<Frame>(text.replace(spelled, &nan).as_bytes());
        assert_eq!(
            *error.cause,
            DecodeCause::FiniteBits(f64::NAN.to_bits().into())
        );
        let bad = r#"{"bytes":{"value":"!"}}"#;
        let error = json_refusal::<Frame>(text.replace(spelled, bad).as_bytes());
        assert!(matches!(*error.cause, DecodeCause::Base64(_)));
    }
}

#[test]
fn report_failure_status_outside_one_to_two_fifty_five_is_refused_at_its_field() {
    let report = |label: &str, status: i64| {
        let mut fields = vec![
            ("rendered".to_owned(), "report".to_owned().encode()),
            ("status".to_owned(), status.encode()),
        ];
        if label == "static" {
            fields.push(("trail".into(), Vec::<FOValue>::new().encode()));
        }
        tag(label, Some(record_map(fields)))
    };
    for label in ["static", "faulted"] {
        for status in [0, 256] {
            let error = decode_error::<Report>(&report(label, status));
            assert_eq!(
                error.path,
                [
                    Projection::Payload(label.into()),
                    Projection::Field("status".into())
                ]
            );
            assert_eq!(
                *error.cause,
                DecodeCause::IntegerRange {
                    value: status,
                    target: DecodeIntegerTarget::FailureStatus
                }
            );
        }
        assert!(Report::decode(&report(label, 1)).is_ok());
    }
}

#[test]
fn run_duration_normalization_overflow_and_strict_unknown_field_policy_survive() {
    let duration = |seconds: u64, nanos: u32| {
        record_map(vec![
            ("seconds".into(), Count::from(seconds).encode()),
            ("nanos".into(), nanos.encode()),
        ])
    };
    let value = run().encode();
    let back = Run::decode(&with_field(
        value.clone(),
        "wall",
        tag("some", Some(duration(1, 1_500_000_000))),
    ))
    .unwrap();
    assert_eq!(back.wall, Some(Duration::new(2, 500_000_000)));
    let error = decode_error::<Run>(&with_field(
        value.clone(),
        "wall",
        tag("some", Some(duration(u64::MAX, 1_000_000_000))),
    ));
    assert_eq!(
        error.path,
        [
            Projection::Field("wall".into()),
            Projection::Payload("some".into())
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::DurationOverflow {
            seconds: u64::MAX.into(),
            nanos: 1_000_000_000
        }
    );
    let mut grace = duration(0, 0);
    let FOValue::Map { entries } = &mut grace else {
        panic!("record")
    };
    entries.push(("unknown".into(), true.encode()));
    let error = decode_error::<Run>(&with_field(value, "cleanup-grace", grace));
    assert_eq!(error.path, [Projection::Field("cleanup-grace".into())]);
    assert_eq!(
        *error.cause,
        DecodeCause::UnknownField {
            field: "unknown".into(),
            offered: vec!["seconds".into(), "nanos".into()]
        }
    );
}

#[test]
fn every_probe_crosses_a_frame_whole() {
    assert_eq!(Probe::RecordedGrants.encode(), tag("recorded-grants", None));
    assert_eq!(Probe::RetainedCgroups.encode(), tag("remnants", None));
    for probe in [
        Probe::BindingCount,
        Probe::LeasedBindingCount,
        Probe::LargestBindingBytes,
        Probe::EnvVar("A".into()),
        Probe::Cwd,
        Probe::Home,
        Probe::BuiltinNames,
        Probe::PathBytes("a/b".into()),
        Probe::Workers,
        Probe::SessionEnded,
        Probe::CompletionNames,
        Probe::PathEntries("a/b".into()),
        Probe::Grants,
        Probe::RetainedCgroups,
        Probe::RecordedGrants,
    ] {
        round_trip(&Frame::Probe {
            id: DispatchId(1),
            probe,
        });
    }
}

#[test]
fn typed_probe_refusals_keep_all_causes_in_the_existing_datum_convention() {
    for cause in [
        ProbeFailure::Busy,
        ProbeFailure::WorkerPanicked,
        ProbeFailure::Unencodable(FrameTooLarge {
            actual: u64::MAX.into(),
            limit: 100u64.into(),
        }),
    ] {
        round_trip(&Event::Reading(Err(cause)));
    }
    let error = decode_error::<Event>(&tag(
        "reading",
        Some(tag("err", Some(tag("unknown-probe-failure", None)))),
    ));
    assert_eq!(
        error.path,
        [
            Projection::Payload("reading".into()),
            Projection::Payload("err".into())
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::UnknownTag { .. }));
}

#[test]
fn a_child_parent_stays_opaque_until_the_child_reads_it() {
    let parent = Marshalled::decode(&crate::data::Bytes::from(&b"not JSON"[..]).encode())
        .expect("bytes are marshalled");
    let attach = Attach {
        engine: attach().engine,
        origin: Origin::Child(parent),
    };
    round_trip(&attach);
    let Origin::Child(parent) = attach.origin else {
        panic!("child")
    };
    assert!(crate::marshal::read(&crate::test_helper::core_runtime(), &parent).is_err());
    let error = decode_error::<Origin>(&tag("child", Some("!".to_owned().encode())));
    assert_eq!(error.path, [Projection::Payload("child".into())]);
    assert!(matches!(*error.cause, DecodeCause::Shape { .. }));
}

#[test]
fn recorded_grants_round_trip_and_default_to_an_empty_stack() {
    let stack = GrantStack::root();
    let recorded = round_trip(&RecordedGrants::seal(stack.clone()));
    assert_eq!(recorded.open().unwrap(), stack);
    assert!(!recorded.is_empty());
    let empty = RecordedGrants::seal(GrantStack::default());
    assert!(empty.is_empty());
    assert_eq!(empty, RecordedGrants::default());
    assert_eq!(empty.open().unwrap(), GrantStack::default());
}

#[test]
fn a_malformed_seal_is_refused_at_open_under_recorded_grants() {
    let recorded = RecordedGrants::decode(&FOValue::Unit).expect("recorded grants cross unread");
    let Err(error) = recorded.open() else {
        panic!("a unit is no stack")
    };
    let Reason::Protocol(failure) = &error.reason else {
        panic!("a protocol refusal: {error}")
    };
    assert!(matches!(
        **failure,
        ProtocolFailure::Decode {
            kind: ProtocolData::RecordedGrants,
            ..
        }
    ));
}

#[test]
fn completed_deep_data_prefixes_are_drained_when_later_elements_or_durations_fail() {
    on_a_small_stack(|| {
        let deep = format!(
            "{}\"unit\"{}",
            r#"{"list":{"items":["#.repeat(DEPTH),
            "]}}".repeat(DEPTH)
        );
        let bytes = format!(
            r#"{{"variant":{{"label":"session","payload":{{"variant":{{"label":"deferred-surface","payload":{{"list":{{"items":[{deep},{{"bytes":{{"value":"!"}}}}]}}}}}}}}}}}}"#
        );
        assert!(matches!(
            json::from_datum_slice::<Frame>(bytes.as_bytes()),
            Err(JsonInputFailure::Decode(_))
        ));
        let program = Program::Hook {
            name: HookName::session("deep"),
            args: vec![deep_list(DEPTH)],
        };
        let value = Run::captured(program, crate::source::SourceOrigin::named("<deep>")).encode();
        let overflow = record_map(vec![
            ("seconds".into(), Count::from(u64::MAX).encode()),
            ("nanos".into(), 1_000_000_000_u32.encode()),
        ]);
        assert!(Run::decode(&with_field(value, "wall", tag("some", Some(overflow)))).is_err());
    });
}

#[test]
fn a_deep_surfaced_value_round_trips_in_a_frame() {
    on_a_small_stack(|| {
        let frame = Frame::Event {
            id: DispatchId(1),
            event: Event::Surface(deep_mixed(DEPTH)),
        };
        let back = json::from_datum_slice::<Frame>(&json::to_datum_vec(frame.clone())).unwrap();
        assert!(back == frame, "a deep surfaced value crosses intact");
    });
}

#[test]
fn an_error_record_refuses_a_misshapen_field_at_its_path() {
    let value = with_field(
        ErrorFact::new(
            Reason::Cancelled,
            "original".into(),
            crate::test_helper::site(),
        )
        .encode(),
        "frame",
        FOValue::Int { value: 3 },
    );
    let ran = with_field(
        ran(Ending::Ok(FOValue::Unit)).encode(),
        "ending",
        tag("err", Some(value)),
    );
    let error = decode_error::<Report>(&tag("ran", Some(ran)));
    assert_eq!(
        error.path,
        [
            Projection::Payload("ran".into()),
            Projection::Field("ending".into()),
            Projection::Payload("err".into()),
            Projection::Field("frame".into())
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::Shape {
            expected: Expected::Shape(ValueShape::String),
            found: Found::Int(3)
        }
    );
}

#[test]
fn every_admitted_root_refuses_a_wrong_datum_shape() {
    fn shape<T: Datum + Debug>() {
        assert!(matches!(
            *decode_error::<T>(&FOValue::Int { value: 0 }).cause,
            DecodeCause::Shape { .. }
        ));
    }
    shape::<Frame>();
    shape::<Attach>();
    shape::<EngineSpec>();
    shape::<Origin>();
    shape::<FreshSession>();
    shape::<Run>();
    shape::<Program>();
    shape::<Event>();
    shape::<SessionEvent>();
    shape::<Report>();
    shape::<Ran>();
    shape::<WireError>();
    shape::<Ending>();
    shape::<Control>();
    shape::<Reason>();
    shape::<ErrorFact>();
}

#[cfg(unix)]
#[test]
fn a_non_unicode_host_path_crosses_every_path_slot_losslessly() {
    use std::os::unix::ffi::OsStringExt;
    let bad = || EnginePath::Host(std::ffi::OsString::from_vec(vec![b'/', 0xff]).into());
    let mut home = attach();
    home.engine.home = bad();
    round_trip(&home);
    let mut cwd = attach();
    let Origin::Fresh(session) = &mut cwd.origin else {
        panic!("expected a fresh session")
    };
    session.cwd = bad();
    round_trip(&cwd);
}
