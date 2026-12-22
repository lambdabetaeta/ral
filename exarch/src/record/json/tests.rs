//! Source fixtures for the record representation boundary; no log I/O.
use super::chat::{RawCustomPart, RawForeignValue, RawToolCall};
use super::*;
use crate::card::{Field, FieldVal, Mark, Measure, Readout, Seg};
use crate::failure::{
    CredentialCause, CredentialService, InvertedTurnSpan, ProviderStop, ServiceCause,
    ServiceOperation, StreamTimeoutKind, ViaFailure,
};
use crate::record::{Birth, BirthKind, ScheduleOrigin, SeedKind, Verb};
use ral_core::data::datum::tag;
use ral_core::data::json::{self, JsonDocument};
use ral_core::fact::{
    ConnectionClosed, ConnectionFailure, ConnectionFault, ErrorFact, JsonInputFailure, Projection,
    ProtocolPeer, Reason, StateFailure,
};
use ral_core::protocol::WireError;
use ral_core::test_helper::deep::{DEPTH, on_a_small_stack};
use std::time::Duration;

/// A commit body holding `rows`, one agent's local line.
fn body(rows: &[&str]) -> String {
    format!(
        r#"{{"at_unix_ms":0,"line":{{"kind":"local","agent":0,"rows":[{}]}}}}"#,
        rows.join(",")
    )
}

fn failure<T: JsonDecode>(text: &str) -> DecodeFailure {
    match json::from_slice::<T>(text.as_bytes()) {
        Err(JsonInputFailure::Decode(error)) => error,
        _ => panic!("expected a typed decode refusal"),
    }
}

fn round_trip<T: JsonDecode + JsonEncode + Serialize>(value: &T) {
    for (format, bytes) in [
        (JsonFormat::Compact, json::to_vec(value).unwrap()),
        (JsonFormat::Pretty, json::to_vec_pretty(value).unwrap()),
    ] {
        assert_eq!(bytes, serialize_structural(value, format));
        let back: T = json::from_slice(&bytes).unwrap();
        assert_eq!(json::to_vec(&back).unwrap(), json::to_vec(value).unwrap());
    }
}

/// `value` writes exactly `wire`, and reads back from either format.
fn spelled<T: JsonDecode + JsonEncode>(value: &T, wire: &str) {
    assert_eq!(
        String::from_utf8(json::to_vec(value).unwrap()).unwrap(),
        wire
    );
    for bytes in [
        json::to_vec(value).unwrap(),
        json::to_vec_pretty(value).unwrap(),
    ] {
        let back: T = json::from_slice(&bytes).unwrap();
        assert_eq!(json::to_vec(&back).unwrap(), wire.as_bytes());
    }
}

/// `value` as its own serde writes it.
fn structural<T: Serialize>(value: &T) -> String {
    String::from_utf8(serialize_structural(value, JsonFormat::Compact)).unwrap()
}

fn encoded<T: JsonEncode>(value: &T) -> String {
    String::from_utf8(json::to_vec(value).unwrap()).unwrap()
}

fn wire() -> WireError {
    WireError {
        reason: Reason::State(Box::new(StateFailure::NoEnquiryHandler)),
        context: Some("host context".into()),
        hints: vec!["first".into(), "second".into()],
    }
}

fn service() -> ServiceFailure {
    ServiceFailure {
        service: "fixture-service".into(),
        operation: ServiceOperation::Chat,
        context: vec![],
        cause: Box::new(ServiceCause::StreamTimeout(StreamTimeoutKind::Read)),
    }
}

fn recording() -> RecordingFailure {
    RecordingFailure::Refused("fixture refusal".into())
}

fn selected() -> Selected {
    Selected::for_test("fixture-model")
}

#[test]
fn record_json_status_uses_one_datum_cause_and_keeps_the_original_refusal() {
    for cause in [
        Cause::ProviderStopped(ProviderStop::ContentFilter("blocked".into())),
        Cause::Restarted,
        Cause::Refused(wire()),
        Cause::Panicked("lifecycle evidence".into()),
    ] {
        round_trip(&Status::<FOValue>::Failed(cause.clone()));
        round_trip(&Status::<()>::Failed(cause.clone()));
        let back: Cause = json::from_slice(&json::to_vec(&cause).unwrap()).unwrap();
        assert_eq!(back, cause);
    }
    assert!(json::from_slice::<Status<FOValue>>(br#"{"failed":"old sentence"}"#).is_err());
}

#[test]
fn record_json_all_provider_carrier_arms_keep_existing_spelling_and_datum_fields() {
    let at = "2026-11-10T03:00:00Z".parse().unwrap();
    for error in [
        ProviderError::Unavailable(recording()),
        ProviderError::Cancelled(CancelSite::Backoff),
        ProviderError::Transient {
            cause: RetryableProviderCause::Service(service()),
            attempts: u32::MAX,
        },
        ProviderError::Refused(Refusal::held(
            Limit::Allowance,
            Some(at),
            at,
            "service",
            "model",
        )),
        ProviderError::Api {
            model: "m".into(),
            cause: service(),
        },
        ProviderError::Overflow {
            model: "m".into(),
            provider: Some("upstream".into()),
            sent: Some(u64::MAX),
            limit: Some(0),
            listed: None,
            cause: Box::new(service()),
        },
        ProviderError::Truncated {
            cause: Box::new(CutShort::OutputCap {
                stop_reason: "length".into(),
            }),
        },
        ProviderError::Truncated {
            cause: Box::new(CutShort::Stalled(ProviderError::Terminal(service()))),
        },
        ProviderError::Terminal(service()),
        ProviderError::Credential(CredentialFailure {
            account: "a".into(),
            service: CredentialService::Codex,
            cause: CredentialCause::Removed,
        }),
    ] {
        round_trip(&error);
        round_trip(&Forensic::ProviderError {
            error: error.clone(),
        });
        round_trip(&Forensic::Retried { error });
    }
}

#[test]
fn record_json_timestamp_parser_is_the_named_foreign_boundary() {
    let cause = RawDatum::from_datum(ProviderRefusalCause::Service(service()));
    let cause = String::from_utf8(serialize_structural(&cause, JsonFormat::Compact)).unwrap();
    let text = format!(
        r#"{{"limit":"rate","resets_at":"bad-reset","received":"bad-received","cause":{cause}}}"#
    );
    let failure = failure::<Refusal>(&text);
    assert_eq!(failure.path, vec![Projection::Field("resets_at".into())]);
    let DecodeCause::Host(host) = failure.cause.as_ref() else {
        panic!("expected host decode cause, got {:?}", failure.cause);
    };
    assert_eq!(host.host(), "exarch");
    let prefix = "invalid timestamp \"bad-reset\": ";
    assert!(
        host.message().starts_with(prefix) && host.message().len() > prefix.len(),
        "{:?}",
        host.message()
    );
    assert_eq!(host.advice(), [] as [String; 0]);
}

#[test]
fn record_json_via_precedence_and_present_value_paths_are_typed() {
    for (tags, expected) in [
        ("[]", ViaFailure::Empty),
        (r#"["a","a",""]"#, ViaFailure::EmptyTag),
        (r#"["a","b","a"]"#, ViaFailure::DuplicateTag("a".into())),
    ] {
        let text = format!(
            r#"{{"model":"m","label":"l","service":"s","account":"a","via":{tags},"tuning":{{}}}}"#
        );
        let failure = failure::<Selected>(&text);
        assert_eq!(failure.path, vec![Projection::Field("via".into())]);
        assert_eq!(
            *failure.cause,
            DecodeCause::host(&DecodeRefusal::Via(expected))
        );
    }
}

#[test]
fn record_json_nonempty_body_and_post_lists_retain_length_causes() {
    let doc = JsonDocument::parse(body(&[]).as_bytes())
        .map(|doc| RawBody::read(doc.root()).unwrap().validate().unwrap_err())
        .unwrap();
    assert_eq!(
        doc.path,
        vec![
            Projection::Field("line".into()),
            Projection::Payload("local".into()),
            Projection::Field("rows".into())
        ]
    );
    assert_eq!(
        *doc.cause,
        DecodeCause::Length {
            expected: CountRule::AtLeast(1u64.into()),
            got: 0u64.into()
        }
    );
    for text in [
        r#"{"event":"taken","posts":[]}"#,
        r#"{"event":"withdrawn","posts":[]}"#,
    ] {
        assert!(matches!(
            *failure::<LocalControl>(text).cause,
            DecodeCause::Length { .. }
        ));
    }
    assert!(matches!(
        *failure::<Decision>(r#"{"act":"stage","seeds":[]}"#).cause,
        DecodeCause::Length { .. }
    ));
}

#[test]
fn record_json_body_is_object_only_and_strict() {
    let row = r#"{"control":{"event":"job_opened"}}"#;
    let doc = JsonDocument::parse(body(&[row]).as_bytes())
        .map(|doc| RawBody::read(doc.root()).unwrap().validate().map(drop))
        .unwrap();
    assert!(doc.is_ok());
    let line = format!(r#"{{"kind":"local","agent":0,"rows":[{row}]}}"#);
    for text in [
        format!("[0,{line}]"),
        format!(r#"{{"at_unix_ms":0,"line":{line},"other":0}}"#),
        format!(r#"{{"at_unix_ms":0,"at_unix_ms":1,"line":{line}}}"#),
        r#"{"at_unix_ms":0,"line":"job_opened"}"#.into(),
        format!(r#"{{"at_unix_ms":0,"line":["local",0,[{row}]]}}"#),
        format!(
            r#"{{"at_unix_ms":0,"line":{{"kind":"local","agent":0,"agent":1,"rows":[{row}]}}}}"#
        ),
        format!(
            r#"{{"at_unix_ms":0,"line":{{"kind":"local","agent":0,"rows":[{row}],"extra":0}}}}"#
        ),
        format!(
            r#"{{"at_unix_ms":0,"line":{{"kind":"local","kind":"local","agent":0,"rows":[{row}]}}}}"#
        ),
        body(&[r#"{"control":{"event":"job_opened","extra":0}}"#]),
        body(&[r#""job_opened""#]),
    ] {
        let doc = JsonDocument::parse(text.as_bytes()).unwrap();
        assert!(RawBody::read(doc.root()).is_err(), "{text}");
    }
}

#[test]
fn record_json_span_and_nested_locus_seal_keep_domain_operands() {
    let error = failure::<Span>(r#"{"from":18446744073709551615,"to":1}"#);
    assert_eq!(
        *error.cause,
        DecodeCause::host(&DecodeRefusal::TurnSpan(InvertedTurnSpan {
            from: u64::MAX.into(),
            to: 1u64.into(),
        }))
    );
    let error = failure::<Pointer>(
        r#"{"source":1,"loci":[{"seq":{"commit":1,"index":0},"bytes":{"start":0,"end":1},"sum":"ABCDEF0000000000"}]}"#,
    );
    assert_eq!(
        error.path,
        vec![
            Projection::Field("loci".into()),
            Projection::Index(0u64.into()),
            Projection::Field("sum".into())
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::host(&DecodeRefusal::SealSpelling("ABCDEF0000000000".into()))
    );
}

#[test]
fn record_json_context_links_round_trip_all_affected_ancestors() {
    let locus = Locus {
        seq: Seq::new(u64::MAX, 2),
        bytes: 4..12,
        sum: Sum::of(b"fixture"),
    };
    let pointer = Pointer {
        source: AgentId::new(u64::MAX),
        loci: vec![locus],
    };
    for location in [
        Location::Resident,
        Location::Evicted(Span::new(1, 9).unwrap()),
        Location::Withdrawn,
    ] {
        let row = TurnRow {
            id: u64::MAX,
            role: Role::Assistant,
            kind: TurnKind::Inherited,
            label: "turn".into(),
            bytes: usize::MAX,
            location,
        };
        round_trip(&row);
        round_trip(&Linked {
            row,
            at: pointer.clone(),
        });
        round_trip(&SpanRow {
            span: Span::single(u64::MAX),
            role: Role::User,
            kind: ItemKind::Eviction,
            label: "span".into(),
            bytes: usize::MAX,
            location,
        });
    }
    round_trip(&Eviction {
        span: Span::new(1, u64::MAX).unwrap(),
        note: Some("note".into()),
        by: EditAuthority::Model,
    });
}

#[test]
fn record_json_display_status_has_no_reply_value() {
    round_trip(&Status::Replied(()));
    assert_eq!(
        json::from_slice::<Status<()>>(br#"{"replied":null}"#).unwrap(),
        Status::Replied(())
    );
    assert!(json::from_slice::<Status<()>>(br#"{"replied":"unit"}"#).is_err());
    assert!(json::from_slice::<Status<()>>(br#"{"outcome":"replied"}"#).is_err());
    assert!(json::from_slice::<Status<()>>(br#"{"replied":null,"stopped":null}"#).is_err());
}

fn card() -> Card {
    Card(vec![
        Mark::Text {
            spans: vec![crate::card::Span {
                role: Some(crate::card::Role::Strong),
                text: "title".into(),
            }],
        },
        Mark::Measure(Measure {
            label: "count".into(),
            readout: Readout {
                value: u32::MAX,
                max: Some(u32::MAX),
                unit: Some("bytes".into()),
            },
        }),
        Mark::Fields {
            rows: vec![
                Field {
                    label: "field".into(),
                    value: FieldVal::Inline(vec![]),
                },
                Field {
                    label: "readout".into(),
                    value: FieldVal::Readout(Readout {
                        value: 1,
                        max: None,
                        unit: None,
                    }),
                },
            ],
        },
        Mark::Diff {
            path: "file".into(),
            diff: Diff {
                hunks: vec![Hunk {
                    old: 1,
                    new: 2,
                    rows: vec![
                        Row::Context(vec![Seg::plain("context")]),
                        Row::Del(vec![]),
                        Row::Add(vec![Seg {
                            emph: true,
                            text: "new".into(),
                        }]),
                    ],
                }],
                added: 4,
                removed: 1,
            },
        },
        Mark::Raw {
            bytes: vec![0, 255],
        },
    ])
}

#[test]
fn record_json_card_tags_flattened_measures_and_adjacent_rows_preserve_bytes() {
    round_trip(&card());
    round_trip(&Display::Card { card: card() });
    round_trip(&Change {
        path: "file".into(),
        outcome: WriteOutcome::Committed,
        diff: Some(Diff {
            hunks: vec![Hunk {
                old: 0,
                new: 1,
                rows: vec![Row::Add(vec![])],
            }],
            added: 1,
            removed: 0,
        }),
    });
    let _: Card =
        json::from_slice(br#"[["text",[]],["fields",[]],["diff","p",[[],0,0]],["raw",[0,255]]]"#)
            .unwrap();
    let row: Row = json::from_slice(br#"{"segs":[],"tag":"add","ignored":true}"#).unwrap();
    assert!(matches!(row, Row::Add(v) if v.is_empty()));
    let _: Row = json::from_slice(br#"["del",[]]"#).unwrap();
}

#[test]
fn record_json_card_recognized_duplicates_and_missing_tag_content_are_typed() {
    for (text, field) in [
        (r#"[{"mark":"text","mark":"raw","spans":[]}]"#, "mark"),
        (
            r#"[{"mark":"measure","label":"a","value":1,"value":2}]"#,
            "value",
        ),
        (
            r#"[{"mark":"measure","label":"a","label":"b","value":1}]"#,
            "label",
        ),
    ] {
        assert!(
            matches!(*failure::<Card>(text).cause, DecodeCause::DuplicateField(found) if found == field)
        );
    }
    assert!(
        matches!(*failure::<Row>(r#"{"tag":"add","segs":[],"segs":[]}"#).cause, DecodeCause::DuplicateField(f) if f == "segs")
    );
    assert!(
        matches!(*failure::<Row>(r#"{"tag":"add"}"#).cause, DecodeCause::MissingField(f) if f == "segs")
    );
    assert!(
        matches!(*failure::<Card>(r#"[{"spans":[]}]"#).cause, DecodeCause::MissingField(f) if f == "mark")
    );
    assert!(matches!(
        *failure::<Measure>(r#"["label",1]"#).cause,
        DecodeCause::JsonShape { .. }
    ));
}

#[test]
fn record_json_card_selected_payload_paths_and_byte_ranges_are_structured() {
    let error =
        failure::<Presentation>(r#"{"display":{"card":{"card":[{"mark":"raw","bytes":[256]}]}}}"#);
    assert_eq!(
        error.path,
        vec![
            Projection::Payload("display".into()),
            Projection::Payload("card".into()),
            Projection::Field("card".into()),
            Projection::Index(0u64.into()),
            Projection::Payload("raw".into()),
            Projection::Field("bytes".into()),
            Projection::Index(0u64.into())
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::JsonNumber { ref text, .. } if text == "256"));
}

#[test]
fn record_json_deep_data_prefixes_are_not_hydrated_before_later_refusal() {
    on_a_small_stack(|| {
        let deep = format!(
            "{}\"unit\"{}",
            r#"{"list":{"items":["#.repeat(DEPTH),
            "]}}".repeat(DEPTH)
        );
        let first =
            format!(r#"{{"display":{{"observation":{{"value":{deep},"deferred":false}}}}}}"#);
        let text = body(&[
            &first,
            r#"{"transcript":{"kind":"evicted","span":{"from":2,"to":1},"by":"model"}}"#,
        ]);
        let doc = JsonDocument::parse(text.as_bytes()).unwrap();
        let raw = RawBody::read(doc.root()).unwrap();
        assert_eq!(
            *raw.validate().unwrap_err().cause,
            DecodeCause::host(&DecodeRefusal::TurnSpan(InvertedTurnSpan {
                from: 2u64.into(),
                to: 1u64.into(),
            }))
        );
        drop(raw);
        let structural = body(&[&first, r#"{"transcript":{"kind":"system","text":false}}"#]);
        let doc = JsonDocument::parse(structural.as_bytes()).unwrap();
        assert!(RawBody::read(doc.root()).is_err());
    });
}

#[test]
fn record_json_raw_recursive_provider_drop_survives_a_later_field_refusal() {
    let prefix = r#"{"truncated":{"cause":{"stalled":"#.repeat(4000);
    let deep = format!(
        "{prefix}{{\"cancelled\":\"backoff\"}}{}",
        "}}}".repeat(4000)
    );
    let text = format!(r#"{{"forensic":{{"retried":{{"error":{deep},"extra":0}}}}}}"#);
    assert!(matches!(
        *failure::<Presentation>(&text).cause,
        DecodeCause::UnknownField { .. }
    ));
    let first = format!(r#"{{"forensic":{{"retried":{{"error":{deep}}}}}}}"#);
    let text = body(&[&first, r#"{"control":{"event":"taken","posts":[]}}"#]);
    let doc = JsonDocument::parse(text.as_bytes()).unwrap();
    assert!(matches!(
        *RawBody::read(doc.root())
            .unwrap()
            .validate()
            .unwrap_err()
            .cause,
        DecodeCause::Length { .. }
    ));
}

#[test]
fn record_json_foreign_json_prefix_cleanup_and_destination_replacement_are_safe() {
    let deep = format!("{}0{}", "[".repeat(4000), "]".repeat(4000));
    let text = format!(
        r#"{{"kind":"assistant_message","turn":1,"message":{{"role":"User","content":[{{"Custom":{{"data":{deep},"model_iden":false}}}}]}}}}"#
    );
    assert!(matches!(
        *failure::<LocalTranscript>(&text).cause,
        DecodeCause::JsonShape { .. }
    ));
    let text = format!(
        r#"{{"kind":"assistant_message","turn":1,"message":{{"role":"User","content":[{{"Custom":{{"data":{{"x":{deep},"x":1}}}}}}]}}}}"#
    );
    let back: LocalTranscript = json::from_slice(text.as_bytes()).unwrap();
    let LocalTranscript::AssistantMessage { message, .. } = back else {
        panic!("assistant message")
    };
    assert!(
        matches!(message.content.iter().next(), Some(ContentPart::Custom(part)) if part.data["x"] == 1)
    );
}

#[test]
fn record_json_transcript_chat_structural_contract_keeps_model_name_asymmetry() {
    let text = br#"{"kind":"assistant_message","turn":18446744073709551615,"message":{"role":"User","content":[{"Custom":{"model_iden":{"adapter_kind":"OpenAI","model_name":"plain"},"data":{"x":18446744073709551615}}}]}}"#;
    let back: LocalTranscript = json::from_slice(text).unwrap();
    let bytes = json::to_vec(&back).unwrap();
    let LocalTranscript::AssistantMessage { message, .. } = &back else {
        panic!("assistant message")
    };
    assert_eq!(
        bytes,
        format!(
            r#"{{"kind":"assistant_message","turn":18446744073709551615,"message":{}}}"#,
            structural(message)
        )
        .as_bytes()
    );
    assert!(
        json::from_slice::<LocalTranscript>(&bytes).is_err(),
        "pinned ModelName writes an enum but reads a borrowed string"
    );
    let escaped = std::str::from_utf8(text)
        .unwrap()
        .replace("plain", r"pl\u0061in");
    assert!(matches!(
        *failure::<LocalTranscript>(&escaped).cause,
        DecodeCause::JsonString(_)
    ));
}

#[test]
fn record_json_nonfinite_bits_and_base64_use_existing_pure_validators() {
    for text in [
        r#"{"replied":{"float":{"value":9218868437227405312}}}"#,
        r#"{"replied":{"bytes":{"value":"!"}}}"#,
    ] {
        let error = failure::<Status<FOValue>>(text);
        assert!(matches!(
            *error.cause,
            DecodeCause::FiniteBits(_) | DecodeCause::Base64(_)
        ));
        assert!(matches!(error.path.first(), Some(Projection::Payload(tag)) if tag == "replied"));
    }
}

#[test]
fn record_json_disconnects_use_repeated_validation_and_later_checks() {
    for cause in [
        Disconnect::Refused(wire()),
        Disconnect::Lost(ConnectionFailure::Closed(ConnectionClosed::Eof(
            ProtocolPeer::Engine,
        ))),
        Disconnect::Lost(ConnectionFailure::Silent(Duration::new(
            u64::MAX,
            999_999_999,
        ))),
        Disconnect::Lost(ConnectionFailure::Faulted(
            ConnectionFault::ReadingForDispatch,
        )),
    ] {
        round_trip(&Forensic::EngineDisconnected {
            cause: cause.clone(),
        });
        let raw = RawDatum::from_datum(cause.clone());
        assert_eq!(raw.validate().unwrap(), cause);
        assert_eq!(raw.validate().unwrap(), cause);
    }
    let first = format!(
        r#"{{"forensic":{}}}"#,
        structural(&Forensic::EngineDisconnected {
            cause: Disconnect::Refused(wire()),
        })
    );
    let text = body(&[&first, r#"{"control":{"event":"taken","posts":[]}}"#]);
    let doc = JsonDocument::parse(text.as_bytes()).unwrap();
    assert!(matches!(
        *RawBody::read(doc.root())
            .unwrap()
            .validate()
            .unwrap_err()
            .cause,
        DecodeCause::Length { .. }
    ));
}

#[test]
fn record_json_engine_loss_requires_the_lost_wrapper() {
    let closed = r#"{"variant":{"label":"closed","payload":{"variant":{"label":"transport-dropped","payload":null}}}}"#;
    for forensic in ["engine_disconnected", "engine_replacing"] {
        let record = |cause: &str| format!(r#"{{"{forensic}":{{"cause":{cause}}}}}"#);
        assert_eq!(
            failure::<Forensic>(&record(closed)).path,
            [
                Projection::Payload(forensic.into()),
                Projection::Field("cause".into())
            ],
        );
        let lost = format!(r#"{{"variant":{{"label":"lost","payload":{closed}}}}}"#);
        let text = record(&lost);
        let decoded: Forensic = json::from_slice(text.as_bytes()).unwrap();
        assert_eq!(
            serialize_structural(&decoded, JsonFormat::Compact),
            text.as_bytes()
        );
    }
}

#[test]
fn record_json_done_carries_the_small_error_record() {
    let record = ErrorFact::new(
        wire().reason,
        "operation".into(),
        ral_core::test_helper::site(),
    )
    .record();
    let done = Display::Done {
        id: Some(u64::MAX),
        title: "work".into(),
        elapsed_ms: None,
        outcome: Done::Err(record.clone()),
    };
    round_trip(&done);
    let text = json::to_vec(&done).unwrap();
    let Display::Done {
        outcome: Done::Err(back),
        ..
    } = json::from_slice(&text).unwrap()
    else {
        panic!("error ending")
    };
    assert_eq!(back, record);
    let malformed = tag(
        "err",
        Some(FOValue::Map {
            entries: vec![].into(),
        }),
    );
    let raw = RawDatum::<Done>::new(RawFOValue::from_value(&malformed));
    assert!(raw.validate().is_err());
}

#[test]
fn record_json_started_refuses_per_session_fields() {
    let started = Started {
        name: "agent".into(),
        selected: selected(),
        grants: RecordedGrants::default(),
    };
    let encoded = serialize_structural(&started, JsonFormat::Compact);
    let mut tree: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    tree["log_dir"] = serde_json::Value::String("old directory".into());
    assert!(matches!(
        *failure::<Started>(&tree.to_string()).cause,
        DecodeCause::UnknownField { .. }
    ));
}

#[test]
fn record_json_ordinary_products_keep_sequence_optional_unknown_and_duplicate_rules() {
    let _: Selected = json::from_slice(br#"["m",null,"l","s","a",null,{},null]"#).unwrap();
    assert_eq!(
        failure::<Selected>(r#"["m",null,"l","s","a",null,{}]"#)
            .cause
            .as_ref(),
        &DecodeCause::Length {
            expected: CountRule::Exactly(8u64.into()),
            got: 7u64.into(),
        }
    );
    assert!(matches!(
        *failure::<Selected>(
            r#"{"model":"m","label":"l","service":"s","account":"a","tuning":{},"extra":0}"#
        )
        .cause,
        DecodeCause::UnknownField { .. }
    ));
    assert!(
        matches!(*failure::<LocalTranscript>(r#"{"kind":"system","text":"first","text":"second"}"#).cause, DecodeCause::DuplicateField(f) if f == "text")
    );
    let locus: Locus = json::from_slice(br#"{"seq":{"commit":1,"index":0},"bytes":{"start":0,"end":1},"sum":"0123456789abcdef","ignored":true}"#).unwrap();
    assert_eq!(locus.seq(), Seq::new(1, 0));
    assert_eq!(locus.bytes(), 0..1);
    assert_eq!(locus.sum().to_string(), "0123456789abcdef");
}

#[test]
fn record_json_schedule_origin_is_required_and_closed() {
    let mut wire = serde_json::json!({
            "event": "scheduled",
            "label": "provider-reset",
            "schedule": {
                "prompt": "retry",
                "trigger": "at reset",
                "next_unix_ms": 100,
                "fires": 0,
            },
    });
    assert!(matches!(
        *failure::<LocalControl>(&wire.to_string()).cause,
        DecodeCause::MissingField(field) if field == "origin"
    ));
    wire["schedule"]["origin"] = "other".into();
    assert!(matches!(
        *failure::<LocalControl>(&wire.to_string()).cause,
        DecodeCause::UnknownTag { tag, .. } if tag == "other"
    ));
    for (tag, origin) in [
        ("agent", ScheduleOrigin::Agent),
        ("provider_reset", ScheduleOrigin::ProviderReset),
    ] {
        wire["schedule"]["origin"] = tag.into();
        let control: LocalControl = json::from_slice(wire.to_string().as_bytes()).unwrap();
        assert!(
            matches!(&control, LocalControl::Scheduled { schedule, .. } if schedule.origin == origin)
        );
        spelled(&control, &encoded(&control));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json::to_vec(&control).unwrap()).unwrap(),
            wire
        );
    }
}

#[test]
fn record_json_every_local_row_arm_keeps_its_spelling() {
    let eviction = Eviction {
        span: Span::single(1),
        note: None,
        by: EditAuthority::Harness,
    };
    let selected = selected();
    let assistant = ChatMessage::assistant(vec![ContentPart::ToolCall(ToolCall {
        call_id: "call".into(),
        fn_name: "ral".into(),
        fn_arguments: serde_json::json!({}),
        thought_signatures: None,
    })]);
    for (row, wire) in [
        (
            LocalTranscript::System {
                text: "system".into(),
            },
            r#"{"kind":"system","text":"system"}"#.to_owned(),
        ),
        (
            LocalTranscript::UserPrompt {
                turn: u64::MAX,
                text: "prompt".into(),
                voice: Voice::Human,
                preface: None,
            },
            r#"{"kind":"user_prompt","turn":18446744073709551615,"text":"prompt","voice":"human"}"#
                .into(),
        ),
        (
            LocalTranscript::UserPrompt {
                turn: 3,
                text: "prompt".into(),
                voice: Voice::Human,
                preface: Some("the folders changed".into()),
            },
            r#"{"kind":"user_prompt","turn":3,"text":"prompt","voice":"human","preface":"the folders changed"}"#
                .into(),
        ),
        (
            LocalTranscript::Steering {
                text: "steer".into(),
                voice: Voice::Harness,
                preface: None,
            },
            r#"{"kind":"steering","text":"steer","voice":"harness"}"#.into(),
        ),
        (
            LocalTranscript::Steering {
                text: "steer".into(),
                voice: Voice::Human,
                preface: Some("the folders changed".into()),
            },
            r#"{"kind":"steering","text":"steer","voice":"human","preface":"the folders changed"}"#
                .into(),
        ),
        (
            LocalTranscript::AssistantMessage {
                turn: 2,
                message: assistant.clone(),
                stop_reason: None,
            },
            format!(
                r#"{{"kind":"assistant_message","turn":2,"message":{}}}"#,
                structural(&assistant)
            ),
        ),
        (
            LocalTranscript::ToolDispatched { id: "call".into() },
            r#"{"kind":"tool_dispatched","id":"call"}"#.into(),
        ),
        (
            LocalTranscript::ToolResult(ToolResult {
                id: "call".into(),
                content: "result".into(),
            }),
            r#"{"kind":"tool_result","id":"call","content":"result"}"#.into(),
        ),
        (
            LocalTranscript::Evicted(eviction),
            r#"{"kind":"evicted","span":{"from":1,"to":1},"by":"harness"}"#.into(),
        ),
        (
            LocalTranscript::Rewound { anchor: 1 },
            r#"{"kind":"rewound","anchor":1}"#.into(),
        ),
    ] {
        spelled(&row, &wire);
    }
    let posted = |sender, text: &str| {
        LocalControl::Posted(LocalPost {
            sender,
            text: text.into(),
        })
    };
    let schedule = Schedule {
        prompt: "prompt".into(),
        trigger: "tomorrow".into(),
        cron: None,
        next_unix_ms: 0,
        fires: u64::MAX,
        origin: ScheduleOrigin::Agent,
    };
    for (row, wire) in [
        (
            LocalControl::JobOpened,
            r#"{"event":"job_opened"}"#.to_owned(),
        ),
        (
            LocalControl::JobSettled {
                job: JobId::from(1),
                stopped: true,
            },
            r#"{"event":"job_settled","job":1,"stopped":true}"#.into(),
        ),
        (
            posted(
                LocalSender::Command(Verb::New {
                    name: Some("other".into()),
                }),
                "cmd",
            ),
            r#"{"event":"posted","sender":{"kind":"command","verb":{"new":{"name":"other"}}},"text":"cmd"}"#
                .into(),
        ),
        (
            posted(
                LocalSender::Human {
                    preface: Some("the folders changed".into()),
                },
                "hello",
            ),
            r#"{"event":"posted","sender":{"kind":"human","preface":"the folders changed"},"text":"hello"}"#
                .into(),
        ),
        (
            posted(LocalSender::Human { preface: None }, "hello"),
            r#"{"event":"posted","sender":{"kind":"human"},"text":"hello"}"#.into(),
        ),
        (
            posted(LocalSender::Surface, "notice"),
            r#"{"event":"posted","sender":{"kind":"surface"},"text":"notice"}"#.into(),
        ),
        (
            LocalControl::Taken {
                posts: NonEmpty::one(PostId(1)),
            },
            r#"{"event":"taken","posts":[1]}"#.into(),
        ),
        (
            LocalControl::Withdrawn {
                posts: NonEmpty::one(PostId(2)),
            },
            r#"{"event":"withdrawn","posts":[2]}"#.into(),
        ),
        (
            LocalControl::Scheduled {
                label: "wake".into(),
                schedule: schedule.clone(),
            },
            format!(
                r#"{{"event":"scheduled","label":"wake","schedule":{}}}"#,
                structural(&schedule)
            ),
        ),
        (
            LocalControl::Unscheduled {
                label: "wake".into(),
            },
            r#"{"event":"unscheduled","label":"wake"}"#.into(),
        ),
        (
            LocalControl::ModelChanged {
                selected: selected.clone(),
            },
            format!(
                r#"{{"event":"model_changed","selected":{}}}"#,
                encoded(&selected)
            ),
        ),
        (
            LocalControl::WindowNarrowed {
                model: "m".into(),
                context_window: u64::MAX,
            },
            r#"{"event":"window_narrowed","model":"m","context_window":18446744073709551615}"#
                .into(),
        ),
    ] {
        spelled(&row, &wire);
        spelled(
            &LocalRow::Control(row),
            &format!(r#"{{"control":{wire}}}"#),
        );
    }
    spelled(
        &Line::Local {
            agent: AgentId::new(7),
            rows: NonEmpty::one(LocalRow::Authored(Authored::Transcript(
                LocalTranscript::Rewound { anchor: 1 },
            ))),
        },
        r#"{"kind":"local","agent":7,"rows":[{"transcript":{"kind":"rewound","anchor":1}}]}"#,
    );
}

#[test]
fn record_json_every_decision_arm_keeps_its_spelling() {
    let id = AgentId::new;
    let started = Started {
        name: "agent".into(),
        selected: selected(),
        grants: RecordedGrants::seal(ral_core::authority::policy::GrantStack::root()),
    };
    let start = encoded(&started);
    let inherited = Inherited {
        turns: vec![],
        evictions: vec![Eviction {
            span: Span::single(1),
            note: None,
            by: EditAuthority::Harness,
        }],
    };
    let carried = encoded(&inherited);
    let note = ChatMessage::user("resumed");
    let spoken = structural(&note);
    let row = || vec![Presentation::Forensic(Forensic::Cancelled)];
    let rows = r#"[{"forensic":"cancelled"}]"#;
    let report = || Some((id(0), "report".to_owned()));
    let told = r#"{"parent":0,"text":"report"}"#;
    let cause = encoded(&Cause::Ended);
    for (decision, wire) in [
        (
            Decision::Found {
                started: started.clone(),
                resumable: true,
                system: "s".into(),
            },
            format!(r#"{{"act":"found","started":{start},"resumable":true,"system":"s"}}"#),
        ),
        (
            Decision::Birth(Birth {
                child: id(1),
                actor: id(0),
                started: started.clone(),
                kind: BirthKind::Helper {
                    task: "task".into(),
                    inherited: None,
                },
                system: "s".into(),
                rows: row(),
            }),
            format!(
                r#"{{"act":"birth","child":1,"actor":0,"started":{start},"kind":{{"kind":"helper","task":"task"}},"system":"s","rows":{rows}}}"#
            ),
        ),
        (
            Decision::Birth(Birth {
                child: id(1),
                actor: id(0),
                started: started.clone(),
                kind: BirthKind::New { command: PostId(2) },
                system: "s".into(),
                rows: vec![],
            }),
            format!(
                r#"{{"act":"birth","child":1,"actor":0,"started":{start},"kind":{{"kind":"new","command":2}},"system":"s","rows":[]}}"#
            ),
        ),
        (
            Decision::Birth(Birth {
                child: id(1),
                actor: id(0),
                started,
                kind: BirthKind::Branch {
                    command: PostId(2),
                    inherited,
                },
                system: "s".into(),
                rows: vec![],
            }),
            format!(
                r#"{{"act":"birth","child":1,"actor":0,"started":{start},"kind":{{"kind":"branch","command":2,"inherited":{carried}}},"system":"s","rows":[]}}"#
            ),
        ),
        (
            Decision::Message {
                actor: id(1),
                target: id(0),
                text: "hi".into(),
                rows: row(),
            },
            format!(r#"{{"act":"message","actor":1,"target":0,"text":"hi","rows":{rows}}}"#),
        ),
        (
            Decision::Pay {
                agent: id(1),
                status: Status::Stopped,
                report: report(),
            },
            format!(r#"{{"act":"pay","agent":1,"status":"stopped","report":{told}}}"#),
        ),
        (
            Decision::Close {
                target: id(1),
                closed: vec![id(2)],
                taken: Some(PostId(3)),
                withdrawn: vec![PostId(4)],
                failed: Some(Cause::Ended),
                report: report(),
            },
            format!(
                r#"{{"act":"close","target":1,"closed":[2],"taken":3,"withdrawn":[4],"failed":{cause},"report":{told}}}"#
            ),
        ),
        (
            Decision::Close {
                target: id(1),
                closed: vec![],
                taken: None,
                withdrawn: vec![],
                failed: None,
                report: None,
            },
            r#"{"act":"close","target":1,"closed":[],"withdrawn":[]}"#.into(),
        ),
        (
            Decision::Dismiss {
                actor: id(0),
                helper: id(1),
                closed: vec![id(2)],
                rows: row(),
            },
            format!(r#"{{"act":"dismiss","actor":0,"helper":1,"closed":[2],"rows":{rows}}}"#),
        ),
        (
            Decision::Clear {
                owner: id(0),
                command: PostId(5),
                closed: vec![],
                withdrawn: vec![PostId(6)],
            },
            r#"{"act":"clear","owner":0,"command":5,"closed":[],"withdrawn":[6]}"#.into(),
        ),
        (
            Decision::Rebind {
                owner: id(0),
                system: "s".into(),
                closed: vec![],
                withdrawn: vec![],
            },
            r#"{"act":"rebind","owner":0,"system":"s","closed":[],"withdrawn":[]}"#.into(),
        ),
        (
            Decision::Fire {
                agent: id(0),
                label: "wake".into(),
                booking: 1,
                next_unix_ms: Some(9),
                wakeup: Some((ScheduleOrigin::ProviderReset, "due".into())),
            },
            r#"{"act":"fire","agent":0,"label":"wake","booking":1,"next_unix_ms":9,"wakeup":{"origin":"provider_reset","text":"due"}}"#
                .into(),
        ),
        (
            Decision::Fire {
                agent: id(0),
                label: "wake".into(),
                booking: 1,
                next_unix_ms: None,
                wakeup: None,
            },
            r#"{"act":"fire","agent":0,"label":"wake","booking":1}"#.into(),
        ),
        (
            Decision::Stage(NonEmpty::one((id(0), SeedKind::Continue, "go".into()))),
            r#"{"act":"stage","seeds":[{"agent":0,"kind":"continue","text":"go"}]}"#.into(),
        ),
        (
            Decision::Open {
                agent: id(0),
                turn: 2,
                interrupted: true,
                imported: vec![PostId(1)],
                discarded: vec![],
                reserved: Some(PostId(7)),
                note,
                rows: vec![],
                report: None,
            },
            format!(
                r#"{{"act":"open","agent":0,"turn":2,"interrupted":true,"imported":[1],"discarded":[],"reserved":7,"note":{spoken},"rows":[]}}"#
            ),
        ),
    ] {
        spelled(&decision, &wire);
        spelled(
            &Line::Decision(decision),
            &format!(r#"{{"kind":"decision","act":{wire}}}"#),
        );
    }
}

#[test]
fn record_json_every_presentation_arm_matches_successful_compact_and_pretty_serde() {
    let displays = vec![
        Display::Thinking {
            text: "think".into(),
        },
        Display::Answer {
            text: "answer".into(),
        },
        Display::ToolCall {
            tool: "ral".into(),
            cmd: "cmd".into(),
            summary: None,
        },
        Display::HarnessCall {
            verb: EnquiryAction::Message,
            subject: None,
            payload: "payload".into(),
            failed: true,
        },
        Display::Verdict {
            call: BlockId::new(Seq::new(1, 0)),
            verdict: Verdict {
                lines: u32::MAX,
                failed: false,
            },
        },
        Display::SubagentDone {
            name: "child".into(),
            outcome: Status::Stopped,
            elapsed_ms: u64::MAX,
        },
        Display::Observation {
            value: FOValue::Float {
                value: ral_core::data::Finite::new(1.5).unwrap(),
            },
            deferred: false,
        },
        Display::Change {
            change: Change {
                path: "file".into(),
                outcome: WriteOutcome::Failed,
                diff: None,
            },
            deferred: true,
        },
        Display::Card { card: card() },
        Display::Done {
            id: None,
            title: "done".into(),
            elapsed_ms: Some(1),
            outcome: Done::Ok(()),
        },
        Display::Context { rows: vec![] },
    ];
    let forensics = vec![
        Forensic::EngineDisconnected {
            cause: Disconnect::Refused(wire()),
        },
        Forensic::EngineReplacing {
            cause: Disconnect::Lost(ConnectionFailure::Closed(ConnectionClosed::Eof(
                ProtocolPeer::Engine,
            ))),
        },
        Forensic::TeardownFailed {
            failure: "lifecycle evidence".into(),
        },
        Forensic::TurnStarted {
            turn: u64::MAX,
            tuning: Tuning::default(),
            via: Some(Via::parse("upstream").unwrap()),
        },
        Forensic::UsageDelta {
            usage: Usage::default(),
            generation: Some("generation".into()),
            provider: None,
        },
        Forensic::Cancelled,
        Forensic::Error {
            text: "diagnostic".into(),
        },
        Forensic::Nudge {
            cause: "nudge".into(),
            spent: Some(Spent {
                used: u32::MAX,
                max: u32::MAX,
            }),
        },
        Forensic::ProviderError {
            error: ProviderError::Terminal(service()),
        },
        Forensic::Retried {
            error: ProviderError::Cancelled(CancelSite::BeforeRequest),
        },
        Forensic::SystemNote {
            text: "note".into(),
        },
        Forensic::HarnessResult {
            text: "result".into(),
        },
        Forensic::Pin { key: "pin".into() },
        Forensic::Unpin { key: "pin".into() },
        Forensic::Reap {
            title: "worker".into(),
            cause: "retention".into(),
        },
        Forensic::Prune {
            names: vec!["binding".into()],
            idle_calls: vec![u64::MAX],
        },
    ];
    for display in displays {
        round_trip(&display);
        let wire = format!(r#"{{"display":{}}}"#, structural(&display));
        spelled(&Presentation::Display(display.clone()), &wire);
        spelled(
            &LocalRow::Authored(Authored::Present(Presentation::Display(display))),
            &wire,
        );
    }
    for forensic in forensics {
        round_trip(&forensic);
        let wire = format!(r#"{{"forensic":{}}}"#, structural(&forensic));
        spelled(&Presentation::Forensic(forensic.clone()), &wire);
        spelled(
            &LocalRow::Authored(Authored::Present(Presentation::Forensic(forensic))),
            &wire,
        );
    }
}

#[test]
fn record_json_unknown_tags_are_refused_at_every_level() {
    fn refused<T: JsonDecode>(text: &str, unknown: &str) {
        let error = failure::<T>(text);
        assert!(
            matches!(&*error.cause, DecodeCause::UnknownTag { tag, .. } if tag == unknown),
            "{text}: {:?}",
            error.cause
        );
    }
    refused::<Line>(r#"{"kind":"commit"}"#, "commit");
    refused::<Decision>(r#"{"act":"retire"}"#, "retire");
    refused::<LocalRow>(r#"{"record":{}}"#, "record");
    refused::<Presentation>(r#"{"control":{}}"#, "control");
    refused::<Presentation>(r#"{"display":{"banner":{}}}"#, "banner");
    refused::<Presentation>(r#"{"forensic":{"banner":{}}}"#, "banner");
    // What only a decision writes has no local spelling.
    for event in ["session_started", "session_closed", "cleared", "dismissed"] {
        refused::<LocalControl>(&format!(r#"{{"event":"{event}"}}"#), event);
    }
    for kind in ["inherited", "import", "cleared"] {
        refused::<LocalTranscript>(&format!(r#"{{"kind":"{kind}"}}"#), kind);
    }
    for kind in ["agent", "report", "wakeup", "seed"] {
        refused::<LocalControl>(
            &format!(r#"{{"event":"posted","sender":{{"kind":"{kind}"}},"text":""}}"#),
            kind,
        );
    }
}

#[test]
fn record_json_chat_all_content_arms_are_audited_structural_reuse() {
    let message = ChatMessage::user(genai::chat::MessageContent::from_parts(vec![
        ContentPart::Text("text".into()),
        ContentPart::Binary(Binary::from_base64(
            "image/png",
            "not-validated-as-base64",
            None,
        )),
        ContentPart::Binary(Binary::from_url(
            "image/png",
            "not-validated-as-url",
            Some("name".into()),
        )),
        ContentPart::ToolCall(ToolCall {
            call_id: "id".into(),
            fn_name: "fn".into(),
            fn_arguments: serde_json::json!({"count":u64::MAX}),
            thought_signatures: Some(vec!["signature".into()]),
        }),
        ContentPart::ToolResponse(ToolResponse::new("id", "result")),
        ContentPart::ThoughtSignature("thought".into()),
        ContentPart::ReasoningContent("reasoning".into()),
        ContentPart::Custom(CustomPart {
            model_iden: None,
            data: serde_json::json!({"x":[true,null,"text"]}),
        }),
    ]))
    .with_options(MessageOptions::default());
    let wire = format!(
        r#"{{"kind":"assistant_message","turn":1,"message":{}}}"#,
        structural(&message)
    );
    spelled(
        &LocalTranscript::AssistantMessage {
            turn: 1,
            message,
            stop_reason: None,
        },
        &wire,
    );
}

#[test]
fn record_json_deep_malformed_disconnect_fails_alike_each_time() {
    on_a_small_stack(|| {
        let deep = format!(
            "{}\"unit\"{}",
            r#"{"list":{"items":["#.repeat(DEPTH),
            "]}}".repeat(DEPTH)
        );
        let text = format!(
            r#"{{"variant":{{"label":"refused","payload":{{"map":{{"entries":[["context",{{"variant":{{"label":"none","payload":null}}}}],["hints",{{"list":{{"items":[]}}}}],["reason",{deep}]]}}}}}}}}"#
        );
        let doc = JsonDocument::parse(text.as_bytes()).unwrap();
        let raw: RawDatum<Disconnect> = decode_structural(doc.root()).unwrap();
        let first = raw.validate().unwrap_err();
        assert_eq!(first, raw.validate().unwrap_err());
        assert!(
            matches!(first.path.as_slice(), [Projection::Payload(tag), Projection::Field(field)] if tag == "refused" && field == "reason")
        );
    });
}

#[test]
fn record_json_internal_numeric_buffering_keeps_streaming_tag_precedence() {
    for text in [
        r#"{"ignored":1e400,"mark":"text","spans":[]}"#,
        r#"{"mark":"text","ignored":1e400,"spans":[]}"#,
        r#"{"ignored":1e400,"mark":"unknown"}"#,
        r#"{"mark":"text","ignored":1e400,"mark":"raw"}"#,
        r#"{"ignored":1e400}"#,
        r#"["text",[],1e400]"#,
    ] {
        assert!(
            matches!(*failure::<Mark>(text).cause, DecodeCause::JsonNumber { ref text, .. } if text == "1e400")
        );
    }
    assert!(matches!(
        *failure::<Mark>(r#"{"mark":"unknown","ignored":1e400}"#).cause,
        DecodeCause::UnknownTag { .. }
    ));
    assert!(
        matches!(*failure::<Mark>(r#"{"mark":"text","mark":1e400,"ignored":1e400}"#).cause, DecodeCause::DuplicateField(f) if f == "mark")
    );
    let _: Mark = json::from_slice(br#"{"mark":"text","spans":[],"ignored":1e300}"#).unwrap();
}

#[test]
fn record_json_adjacent_numeric_buffering_depends_on_tag_content_order_only() {
    let tag_first = r#"{"tag":"add","segs":[{"emph":false,"text":"x","ignored":1e400}]}"#;
    let content_first = r#"{"segs":[{"emph":false,"text":"x","ignored":1e400}],"tag":"add"}"#;
    let _: Row = json::from_slice(tag_first.as_bytes()).unwrap();
    let error = failure::<Row>(content_first);
    assert_eq!(
        error.path,
        vec![
            Projection::Field("segs".into()),
            Projection::Index(0u64.into()),
            Projection::Field("ignored".into())
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::JsonNumber { ref text, .. } if text == "1e400"));
    for row in [tag_first, content_first] {
        let mark = format!(
            r#"{{"mark":"diff","path":"p","diff":{{"hunks":[{{"old":1,"new":1,"rows":[{row}]}}],"added":1,"removed":0}}}}"#
        );
        assert!(
            matches!(*failure::<Mark>(&mark).cause, DecodeCause::JsonNumber { ref text, .. } if text == "1e400")
        );
    }
    let _: Row = json::from_slice(br#"{"ignored":1e400,"tag":"add","segs":[]}"#).unwrap();
}

#[test]
fn record_json_flattened_measure_preflights_buffered_fields_not_direct_label() {
    assert!(
        matches!(*failure::<Measure>(r#"{"label":"l","value":1,"ignored":1e400}"#).cause, DecodeCause::JsonNumber { ref text, .. } if text == "1e400")
    );
    assert!(matches!(
        *failure::<Measure>(r#"{"label":false,"ignored":1e400}"#).cause,
        DecodeCause::JsonShape { .. }
    ));
    assert!(matches!(
        *failure::<Measure>(r#"{"ignored":1e400,"label":false}"#).cause,
        DecodeCause::JsonNumber { .. }
    ));
    let _: Measure = json::from_slice(br#"{"label":"l","value":1,"ignored":1e300}"#).unwrap();
}

#[test]
fn record_json_foreign_objects_keep_insertion_order_and_replace_in_original_slot() {
    for (input, expected) in [
        (r#"{"z":1,"a":2}"#, r#"{"z":1,"a":2}"#),
        (r#"{"z":1,"a":2,"z":3}"#, r#"{"z":3,"a":2}"#),
    ] {
        let text = format!(r#"{{"call_id":"c","fn_name":"f","fn_arguments":{input}}}"#);
        let document = JsonDocument::parse(text.as_bytes()).unwrap();
        let raw = RawToolCall::read(document.root()).unwrap();
        raw.check().unwrap();
        let tool = raw.hydrate();
        let raw = RawToolCall::from_value(&tool).unwrap();
        assert_eq!(tool.fn_arguments.to_string(), expected);
        assert_eq!(
            serialize_structural(&raw, JsonFormat::Compact),
            format!(r#"{{"call_id":"c","fn_name":"f","fn_arguments":{expected}}}"#).as_bytes()
        );

        let text = format!(r#"{{"data":{input}}}"#);
        let document = JsonDocument::parse(text.as_bytes()).unwrap();
        let raw = RawCustomPart::read(document.root()).unwrap();
        raw.check().unwrap();
        let custom = raw.hydrate();
        let raw = RawCustomPart::from_value(&custom).unwrap();
        assert_eq!(
            serialize_structural(&raw, JsonFormat::Compact),
            format!(r#"{{"model_iden":null,"data":{expected}}}"#).as_bytes()
        );
    }
}

#[test]
fn record_json_optional_object_fields_are_required_positional_slots() {
    for text in [
        r#"["m",null,"l","s","a",null,{}]"#,
        r#"["m",null,"l","s","a"]"#,
    ] {
        assert!(serde_json::from_str::<Selected>(text).is_err());
        assert!(matches!(
            failure::<Selected>(text).cause.as_ref(),
            DecodeCause::Length { .. }
        ));
    }
    let full = br#"["m",null,"l","s","a",null,{},null]"#;
    let _: Selected = json::from_slice(full).unwrap();
    let _: Selected = serde_json::from_slice(full).unwrap();
    let _: Selected =
        json::from_slice(br#"{"model":"m","label":"l","service":"s","account":"a","tuning":{}}"#)
            .unwrap();

    let document = JsonDocument::parse(br#"["User",[]]"#).unwrap();
    let error = RawChatMessage::read(document.root()).unwrap_err();
    assert_eq!(
        error.cause.as_ref(),
        &DecodeCause::Length {
            expected: CountRule::Exactly(3u64.into()),
            got: 2u64.into(),
        }
    );
    let document = JsonDocument::parse(br#"["User",[],null]"#).unwrap();
    assert!(RawChatMessage::read(document.root()).is_ok());
    let document = JsonDocument::parse(br#"["c","f",{}]"#).unwrap();
    assert!(matches!(
        RawToolCall::read(document.root())
            .unwrap_err()
            .cause
            .as_ref(),
        DecodeCause::Length { .. }
    ));
    let document = JsonDocument::parse(br#"["c","f",{},null]"#).unwrap();
    assert!(RawToolCall::read(document.root()).is_ok());
}

#[test]
fn record_json_foreign_raw_value_sentinel_is_special_only_in_first_member() {
    for (input, expected) in [
        (r#"{"$serde_json::private::RawValue":"1"}"#, "1"),
        (
            r#"{"$serde_json::private::RawValue":"{\"z\":1,\"a\":2,\"z\":3}"}"#,
            r#"{"z":3,"a":2}"#,
        ),
        (
            r#"{"z":1,"$serde_json::private::RawValue":"1"}"#,
            r#"{"z":1,"$serde_json::private::RawValue":"1"}"#,
        ),
    ] {
        let tool = format!(r#"{{"call_id":"c","fn_name":"f","fn_arguments":{input}}}"#);
        let document = JsonDocument::parse(tool.as_bytes()).unwrap();
        let raw = RawToolCall::read(document.root()).unwrap();
        assert_eq!(raw.hydrate().fn_arguments.to_string(), expected);
        assert_eq!(
            serde_json::from_str::<ToolCall>(&tool)
                .unwrap()
                .fn_arguments
                .to_string(),
            expected
        );

        let custom = format!(r#"{{"data":{input}}}"#);
        let document = JsonDocument::parse(custom.as_bytes()).unwrap();
        let raw = RawCustomPart::read(document.root()).unwrap();
        assert_eq!(raw.hydrate().data.to_string(), expected);
        assert_eq!(
            serde_json::from_str::<CustomPart>(&custom)
                .unwrap()
                .data
                .to_string(),
            expected
        );
    }
}

#[test]
fn record_json_foreign_raw_value_sentinel_failures_are_typed_at_the_source_field() {
    let text = br#"{"data":{"$serde_json::private::RawValue":"["}}"#;
    let document = JsonDocument::parse(text).unwrap();
    let error = RawCustomPart::read(document.root()).unwrap_err();
    assert_eq!(
        error.path,
        vec![
            Projection::Field("data".into()),
            Projection::Field("$serde_json::private::RawValue".into())
        ]
    );
    assert!(matches!(error.cause.as_ref(), DecodeCause::JsonSyntax(_)));

    let text =
        br#"{"call_id":"c","fn_name":"f","fn_arguments":{"$serde_json::private::RawValue":0}}"#;
    let document = JsonDocument::parse(text).unwrap();
    let error = RawToolCall::read(document.root()).unwrap_err();
    assert_eq!(
        error.path,
        vec![
            Projection::Field("fn_arguments".into()),
            Projection::Field("$serde_json::private::RawValue".into())
        ]
    );
    assert!(matches!(
        error.cause.as_ref(),
        DecodeCause::JsonShape { .. }
    ));

    let document =
        JsonDocument::parse(br#"{"$serde_json::private::RawValue":"1","later":2}"#).unwrap();
    assert!(matches!(
        RawForeignValue::read(document.root())
            .unwrap_err()
            .cause
            .as_ref(),
        DecodeCause::Length { .. }
    ));
    let document = JsonDocument::parse(br#"{"$serde_json::private::RawValue":"[1e400]"}"#).unwrap();
    let error = RawForeignValue::read(document.root()).unwrap_err();
    assert_eq!(
        error.path,
        vec![
            Projection::Field("$serde_json::private::RawValue".into()),
            Projection::Index(0u64.into())
        ]
    );
    assert!(matches!(
        error.cause.as_ref(),
        DecodeCause::JsonNumber { .. }
    ));
}
