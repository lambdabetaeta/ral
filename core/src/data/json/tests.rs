use super::write::{BytesAs, Spelling, VariantsAs};
use super::*;
use crate::data::{Bytes, Entries, FOValue, Finite, Items};
use crate::fact::*;
use crate::test_helper::deep::{
    DEPTH, deep_list, deep_map, deep_mixed, deep_spine, on_a_small_stack,
};
use serde::{Deserialize, Serialize};
use serde_json::ser::{CompactFormatter, PrettyFormatter};
use std::collections::{BTreeMap, BTreeSet};

fn structural<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, DecodeFailure> {
    let document = JsonDocument::parse(bytes).unwrap();
    decode_structural(document.root())
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Product {
    required: u64,
    optional: Option<bool>,
    #[serde(default)]
    defaulted: Vec<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Strict {
    flag: bool,
}

#[derive(Debug, PartialEq, Deserialize)]
enum Choice {
    Empty,
    One(bool),
    Pair(u8, String),
    Product { enabled: bool },
}

#[test]
fn syntax_preserves_order_duplicates_numeric_lexemes_and_source_ranges() {
    let input = br#" {"n":-0,"n":1.00e+02,"big":340282366920938463463374607431768211455} "#;
    let document = JsonDocument::parse(input).unwrap();
    let root = document.root();
    let members: Vec<_> = root.members().unwrap().collect();
    assert_eq!(
        members.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        ["n", "n", "big"]
    );
    assert_eq!(members[0].1.number(), Some("-0"));
    assert_eq!(members[1].1.number(), Some("1.00e+02"));
    assert_eq!(&input[members[1].1.byte_range()], b"1.00e+02");
    assert_eq!(root.source(), &input[1..input.len() - 1]);
}

#[test]
fn syntax_is_flat_at_arbitrary_nesting_and_checks_the_entire_input() {
    let input = format!("{}null{}", "[".repeat(20_000), "]".repeat(20_000));
    let document = JsonDocument::parse(input.as_bytes()).unwrap();
    assert_eq!(document.root().source(), input.as_bytes());
    drop(document);
    for input in [b"null true".as_slice(), b"[1,]", b"{", b"\"\\uD800\""] {
        assert!(JsonDocument::parse(input).is_err());
    }
    let error = JsonDocument::parse(b"[\n  \"\\uD800\"\n]").unwrap_err();
    assert_eq!(error.line, Count::from_u64(2));
    assert!(error.column.to_u64() >= 3);
}

#[test]
fn struct_destination_owns_duplicate_unknown_default_and_sequence_policy() {
    let decoded: Product = structural(br#"{"ignored":1,"required":9,"ignored":2}"#).unwrap();
    assert_eq!(
        decoded,
        Product {
            required: 9,
            optional: None,
            defaulted: vec![]
        }
    );
    assert_eq!(structural::<Product>(br"[9,null,[]]").unwrap(), decoded);
    assert_eq!(structural::<Product>(br"[9,null]").unwrap(), decoded);
    let duplicate = structural::<Product>(br#"{"required":9,"required":10}"#).unwrap_err();
    assert_eq!(duplicate.path, []);
    assert_eq!(
        *duplicate.cause,
        DecodeCause::DuplicateField("required".into())
    );
    assert_eq!(
        *structural::<Product>(b"{}").unwrap_err().cause,
        DecodeCause::MissingField("required".into())
    );
    let unknown = structural::<Strict>(br#"{"flag":true,"other":false}"#).unwrap_err();
    assert_eq!(unknown.path, [] as [DataStep; 0]);
    assert_eq!(
        *unknown.cause,
        DecodeCause::UnknownField(UnknownField {
            field: "other".into(),
            offered: vec!["flag".into()],
        })
    );
    assert_eq!(
        structural::<Strict>(br#"{"flag":true}"#).unwrap(),
        Strict { flag: true }
    );
    assert!(matches!(
        *structural::<Product>(b"[9]").unwrap_err().cause,
        DecodeCause::Length(_)
    ));
}

#[test]
fn maps_and_sets_retain_their_destination_replacement_and_collapse() {
    assert_eq!(
        structural::<BTreeMap<String, u8>>(br#"{"a":1,"a":2}"#).unwrap(),
        BTreeMap::from([("a".into(), 2)])
    );
    assert_eq!(
        structural::<BTreeSet<u8>>(b"[1,1,2]").unwrap(),
        BTreeSet::from([1, 2])
    );
    let value: serde_json::Value = structural(br#"{"a":1,"a":2}"#).unwrap();
    assert_eq!(value["a"], 2);
}

#[test]
fn nested_failures_have_field_index_and_payload_steps() {
    #[derive(Debug, Deserialize)]
    struct Envelope {
        choices: Vec<Choice>,
    }
    assert_eq!(
        structural::<Envelope>(br#"{"choices":[]}"#)
            .unwrap()
            .choices
            .len(),
        0
    );
    let error = structural::<Envelope>(br#"{"choices":[{"Product":{"enabled":3}}]}"#).unwrap_err();
    assert_eq!(
        error.path,
        [
            DataStep::Field("choices".into()),
            DataStep::Index(Count::from_u64(0)),
            DataStep::Payload("Product".into()),
            DataStep::Field("enabled".into())
        ]
    );
    assert_eq!(
        *error.cause,
        DecodeCause::JsonShape(JsonShapeFailure {
            expected: vec![JsonShape::Bool],
            found: JsonShape::Number
        })
    );
    let missing = structural::<Choice>(br#"{"Product":{}}"#).unwrap_err();
    assert_eq!(missing.path, [DataStep::Payload("Product".into())]);
    assert_eq!(*missing.cause, DecodeCause::MissingField("enabled".into()));
}

#[test]
fn enum_payload_and_tuple_cardinality_is_structured() {
    assert_eq!(structural::<Choice>(br#""Empty""#).unwrap(), Choice::Empty);
    assert_eq!(
        structural::<Choice>(br#"{"Empty":null}"#).unwrap(),
        Choice::Empty
    );
    assert_eq!(
        structural::<Choice>(br#"{"Pair":[3,"x"]}"#).unwrap(),
        Choice::Pair(3, "x".into())
    );
    assert_eq!(
        structural::<Choice>(br#"{"Product":[true]}"#).unwrap(),
        Choice::Product { enabled: true }
    );
    assert!(matches!(
        *structural::<Choice>(b"{}").unwrap_err().cause,
        DecodeCause::Length(_)
    ));
    assert!(matches!(
        *structural::<Choice>(br#"{"One":true,"Empty":null}"#)
            .unwrap_err()
            .cause,
        DecodeCause::Length(_)
    ));
    assert_eq!(
        *structural::<Choice>(br#""One""#).unwrap_err().cause,
        DecodeCause::MissingPayload("One".into())
    );
    assert_eq!(
        *structural::<Choice>(br#""Unknown""#).unwrap_err().cause,
        DecodeCause::UnknownTag(UnknownTag {
            tag: "Unknown".into(),
            offered: vec![
                "Empty".into(),
                "One".into(),
                "Pair".into(),
                "Product".into()
            ],
        })
    );
    for input in [b"[1]".as_slice(), b"[1,2,3]"] {
        let error = structural::<(u8, u8)>(input).unwrap_err();
        assert_eq!(
            *error.cause,
            DecodeCause::Length(DecodeLength {
                expected: CountRule::Exactly(Count::from_u64(2)),
                got: Count::from_u64(if input == b"[1]" { 1 } else { 3 }),
            })
        );
    }
}

#[test]
#[expect(
    clippy::string_lit_as_bytes,
    reason = "Each token exercises both the string and byte decoding APIs"
)]
fn primitive_numbers_preserve_pinned_acceptance_and_128_bit_precision() {
    macro_rules! agrees {
        ($ty:ty, $($token:literal),+ $(,)?) => {
            $(
                let pinned = serde_json::from_str::<$ty>($token);
                let typed = structural::<$ty>($token.as_bytes());
                assert_eq!(typed.is_ok(), pinned.is_ok(), "{} as {}", $token, stringify!($ty));
                if let (Ok(typed), Ok(pinned)) = (typed, pinned) { assert_eq!(typed, pinned); }
            )+
        };
    }
    agrees!(i8, "-129", "-128", "127", "128", "-0", "1.0", "1e0");
    agrees!(
        i64,
        "-9223372036854775808",
        "9223372036854775807",
        "9223372036854775808",
        "-0",
        "1e2"
    );
    agrees!(
        u64,
        "9223372036854775808",
        "18446744073709551615",
        "18446744073709551616",
        "-1",
        "-0",
        "1.0"
    );
    agrees!(
        i128,
        "-0",
        "1.0",
        "170141183460469231731687303715884105727",
        "170141183460469231731687303715884105728"
    );
    agrees!(
        u128,
        "340282366920938463463374607431768211455",
        "340282366920938463463374607431768211456",
        "-0"
    );
    agrees!(f32, "1e38", "1e39", "1e999");
    agrees!(f64, "1e308", "1e309", "1e-999", "-0");
    assert_eq!(
        structural::<f64>(b"-0").unwrap().to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(
        structural::<u128>(b"340282366920938463463374607431768211455").unwrap(),
        u128::MAX
    );
    let error = structural::<i64>(b"1.00e+2").unwrap_err();
    assert_eq!(
        *error.cause,
        DecodeCause::JsonNumber(JsonNumberFailure {
            text: "1.00e+2".into(),
            target: JsonNumberTarget::I64,
            cause: JsonNumberFault::NotIntegerRepresentation,
        })
    );
    assert!(matches!(
        *structural::<f64>(b"1e999").unwrap_err().cause,
        DecodeCause::JsonNumber(JsonNumberFailure {
            cause: JsonNumberFault::NonFinite,
            ..
        })
    ));
}

#[test]
#[expect(
    clippy::zero_sized_map_values,
    reason = "The fixture tests numeric JSON map keys with null values"
)]
fn numeric_map_keys_preserve_the_original_escaped_token_rules() {
    for input in [
        r#"{"01":null}"#,
        r#"{"1e0":null}"#,
        r#"{"-0":null}"#,
        r#"{"\u0031":null}"#,
        r#"{"18446744073709551615":null}"#,
    ] {
        let pinned = serde_json::from_str::<BTreeMap<u64, ()>>(input);
        let typed = structural::<BTreeMap<u64, ()>>(input.as_bytes());
        assert_eq!(typed.is_ok(), pinned.is_ok(), "{input}");
        if let (Ok(typed), Ok(pinned)) = (typed, pinned) {
            assert_eq!(typed, pinned);
        }
    }
    let error = structural::<BTreeMap<u8, ()>>(br#"{"256":null}"#).unwrap_err();
    assert_eq!(error.path, [DataStep::Field("256".into())]);
    assert_eq!(
        *error.cause,
        DecodeCause::JsonMapKey(JsonMapKeyFailure {
            text: "256".into(),
            lexeme: r#""256""#.into(),
            target: JsonNumberTarget::U8
        })
    );
}

#[test]
fn borrowed_strings_retain_escape_buffer_acceptance() {
    assert_eq!(structural::<&str>(br#""plain""#).unwrap(), "plain");
    assert_eq!(
        structural::<String>(br#""escaped\n""#).unwrap(),
        "escaped\n"
    );
    assert_eq!(
        *structural::<&str>(br#""escaped\n""#).unwrap_err().cause,
        DecodeCause::JsonString(JsonStringFailure::BorrowedRequired)
    );
}

#[test]
fn finite_and_base64_leaf_failures_are_closed_and_lossless() {
    for bits in [
        f64::NAN.to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
    ] {
        assert_eq!(
            from_slice::<Finite>(bits.to_string().as_bytes()).unwrap_err(),
            JsonInputFailure::Decode(DecodeFailure::new(DecodeCause::FiniteBits(
                FiniteBitsFailure {
                    bits: Count::from_u64(bits)
                }
            )))
        );
    }
    for (text, expected) in [
        (
            "??",
            Base64Failure::InvalidByte(Base64FailureInvalidByte {
                index: Count::from_u64(0),
                byte: b'?',
            }),
        ),
        (
            "A",
            Base64Failure::InvalidLength(Base64FailureInvalidLength {
                length: Count::from_u64(1),
            }),
        ),
        (
            "Zh==",
            Base64Failure::InvalidLastSymbol(Base64FailureInvalidLastSymbol {
                index: Count::from_u64(1),
                byte: b'h',
            }),
        ),
        ("Zg", Base64Failure::InvalidPadding),
    ] {
        assert_eq!(
            *Bytes::from_base64(text).unwrap_err().cause,
            DecodeCause::Base64(expected)
        );
    }
    let bytes = Bytes::from(vec![0, 128, 255]);
    assert_eq!(
        from_slice::<Bytes>(&to_vec(&bytes).unwrap()).unwrap(),
        bytes
    );
    for value in [-0.0, 0.1, f64::MAX] {
        let finite = Finite::new(value).unwrap();
        assert_eq!(
            from_slice::<Finite>(&to_vec(&finite).unwrap())
                .unwrap()
                .get()
                .to_bits(),
            value.to_bits()
        );
    }
}

#[test]
fn raw_first_order_map_entries_stay_a_sequence_with_duplicate_keys() {
    let value = FOValue::Map {
        entries: vec![
            ("x".into(), FOValue::Int { value: 1 }),
            (
                "x".into(),
                FOValue::Bytes {
                    value: vec![0, 255],
                },
            ),
        ]
        .into(),
    };
    let compact = to_vec(&value).unwrap();
    assert_eq!(compact, serde_json::to_vec(&value).unwrap());
    assert_eq!(
        to_vec_pretty(&value).unwrap(),
        serde_json::to_vec_pretty(&value).unwrap()
    );
    assert_eq!(from_slice::<FOValue>(&compact).unwrap(), value);
    let raw = RawFOValue::from_value(&value);
    assert_eq!(serialize_structural(&raw, JsonFormat::Compact), compact);
    assert_eq!(raw.validate().unwrap(), value);
}

#[test]
fn datum_boundary_keeps_logical_paths_and_unit_normalization() {
    #[derive(Debug, Clone, PartialEq)]
    struct Flags {
        enabled: bool,
    }
    crate::record!(Flags { enabled: "enabled" });
    let invalid: FOValue = FOValue::Map {
        entries: vec![("enabled".into(), FOValue::Int { value: 1 })].into(),
    };
    let JsonInputFailure::Decode(error) =
        from_datum_slice::<Flags>(&to_vec(&invalid).unwrap()).unwrap_err()
    else {
        panic!("semantic failure")
    };
    assert_eq!(error.path, [DataStep::Field("enabled".into())]);
    assert!(matches!(*error.cause, DecodeCause::Shape(_)));
    let count = Count::from_u64(u64::MAX);
    assert_eq!(
        from_datum_slice::<Count>(&to_datum_vec(&count)).unwrap(),
        count
    );
    assert_eq!(
        from_datum_slice::<Option<()>>(&to_datum_vec(&Some(()))).unwrap(),
        Some(())
    );
}

#[test]
fn first_order_clone_preserves_shape_and_order() {
    let value = FOValue::List {
        items: vec![
            FOValue::Int { value: 1 },
            FOValue::Map {
                entries: vec![
                    ("duplicate".into(), FOValue::Int { value: 2 }),
                    (
                        "duplicate".into(),
                        FOValue::Variant {
                            label: "payload".into(),
                            payload: Some(FOValue::Int { value: 3 }.into()),
                        },
                    ),
                ]
                .into(),
            },
            FOValue::Variant {
                label: "bare".into(),
                payload: None,
            },
        ]
        .into(),
    };
    let cloned = value.clone();
    assert_eq!(cloned, value);
    let FOValue::List { items } = &cloned else {
        panic!("a list")
    };
    let FOValue::Map { entries } = &items[1] else {
        panic!("a map")
    };
    assert_eq!(entries.len(), 2);
    assert!(matches!(&entries[1].1, FOValue::Variant { label, .. } if label == "payload"));
}

/// One of every kind, a map key repeated and a payload absent.
fn every_kind() -> FOValue {
    FOValue::List {
        items: vec![
            FOValue::Unit,
            FOValue::Bool { value: true },
            FOValue::Int { value: -7 },
            FOValue::Float {
                value: Finite::new(0.5).unwrap(),
            },
            FOValue::String { value: "s".into() },
            FOValue::Bytes { value: vec![1, 2] },
            FOValue::Map {
                entries: vec![
                    ("k".into(), FOValue::Unit),
                    (
                        "k".into(),
                        FOValue::Variant {
                            label: "bare".into(),
                            payload: None,
                        },
                    ),
                ]
                .into(),
            },
            FOValue::Variant {
                label: "tag".into(),
                payload: Some(FOValue::Int { value: 1 }.into()),
            },
        ]
        .into(),
    }
}

#[test]
fn the_transport_spelling_is_serdes() {
    assert_eq!(
        write(&every_kind(), CompactFormatter, Spelling::Transport),
        concat!(
            r#"{"list":{"items":["unit",{"bool":{"value":true}},{"int":{"value":-7}},"#,
            r#"{"float":{"value":4602678819172646912}},{"string":{"value":"s"}},"#,
            r#"{"bytes":{"value":"AQI="}},{"map":{"entries":[["k","unit"],"#,
            r#"["k",{"variant":{"label":"bare","payload":null}}]]}},"#,
            r#"{"variant":{"label":"tag","payload":{"int":{"value":1}}}}]}}"#,
        )
    );
}

#[test]
fn deep_values_cross_the_wire() {
    on_a_small_stack(|| {
        for value in [deep_list, deep_map, deep_spine, deep_mixed].map(|build| build(DEPTH)) {
            let crossed = [
                from_slice::<FOValue>(&to_vec(&value).unwrap()).unwrap(),
                RawFOValue::from_value(&value).validate().unwrap(),
                from_datum_slice::<FOValue>(&to_datum_vec(&value)).unwrap(),
            ];
            for back in crossed {
                assert!(back == value, "a deep value crosses intact");
            }
        }
    });
}

#[test]
fn a_malformed_wire_value_is_refused_where_it_is() {
    let payload = |kind: &str| DataStep::Payload(kind.into());
    let field = |name: &str| DataStep::Field(name.into());
    let nan = f64::NAN.to_bits();
    let cases = [
        (
            r#"{"bogus":{"value":1}}"#.to_string(),
            vec![],
            DecodeCause::UnknownTag(UnknownTag {
                tag: "bogus".into(),
                offered: [
                    "unit", "bool", "int", "float", "string", "bytes", "list", "map", "variant",
                ]
                .map(String::from)
                .to_vec(),
            }),
        ),
        (
            r#"{"int":{}}"#.to_string(),
            vec![payload("int")],
            DecodeCause::MissingField("value".into()),
        ),
        (
            r#"{"int":{"value":1,"extra":2}}"#.to_string(),
            vec![payload("int")],
            DecodeCause::UnknownField(UnknownField {
                field: "extra".into(),
                offered: vec!["value".into()],
            }),
        ),
        (
            r#"{"int":{"value":1},"bool":{"value":true}}"#.to_string(),
            vec![],
            DecodeCause::Length(DecodeLength {
                expected: CountRule::Exactly(Count::from_u64(1)),
                got: Count::from_u64(2),
            }),
        ),
        (
            r#"{"int":[1]}"#.to_string(),
            vec![payload("int")],
            DecodeCause::JsonShape(JsonShapeFailure {
                expected: vec![JsonShape::Object],
                found: JsonShape::Array,
            }),
        ),
        (
            r#"{"bytes":{"value":"??"}}"#.to_string(),
            vec![payload("bytes"), field("value")],
            DecodeCause::Base64(Base64Failure::InvalidByte(Base64FailureInvalidByte {
                index: Count::from_u64(0),
                byte: b'?',
            })),
        ),
        (
            format!(r#"{{"float":{{"value":{nan}}}}}"#),
            vec![payload("float"), field("value")],
            DecodeCause::FiniteBits(FiniteBitsFailure {
                bits: Count::from_u64(nan),
            }),
        ),
    ];
    on_a_small_stack(|| {
        for (node, steps, cause) in cases {
            let level = [
                payload("list"),
                field("items"),
                DataStep::Index(Count::from_u64(0)),
            ];
            for depth in [0, DEPTH] {
                let text = format!(
                    "{}{node}{}",
                    r#"{"list":{"items":["#.repeat(depth),
                    "]}}".repeat(depth)
                );
                let Err(JsonInputFailure::Decode(failure)) = from_slice::<FOValue>(text.as_bytes())
                else {
                    panic!("{node} is refused")
                };
                let path = level.iter().cycle().take(3 * depth).chain(&steps);
                assert!(failure.path.iter().eq(path), "{node} at depth {depth}");
                assert_eq!(*failure.cause, cause);
            }
        }
    });
}

#[test]
fn the_user_spellings_are_exact() {
    let value = FOValue::List {
        items: vec![
            FOValue::Variant {
                label: "some".into(),
                payload: Some(FOValue::Unit.into()),
            },
            FOValue::Variant {
                label: "none".into(),
                payload: None,
            },
            FOValue::Bytes {
                value: vec![104, 105, 255],
            },
        ]
        .into(),
    };
    for (variants, bytes, text) in [
        (
            VariantsAs::Tagged,
            BytesAs::Ints,
            r#"[{"tag":"some","payload":null},{"tag":"none"},[104,105,255]]"#,
        ),
        (
            VariantsAs::Tagged,
            BytesAs::Lossy,
            r#"[{"tag":"some","payload":null},{"tag":"none"},"hi�"]"#,
        ),
        (
            VariantsAs::Tagged,
            BytesAs::Base64,
            r#"[{"tag":"some","payload":null},{"tag":"none"},"aGn/"]"#,
        ),
        (
            VariantsAs::Keyed,
            BytesAs::Ints,
            r#"[{"some":null},"none",[104,105,255]]"#,
        ),
        (
            VariantsAs::Keyed,
            BytesAs::Lossy,
            r#"[{"some":null},"none","hi�"]"#,
        ),
        (
            VariantsAs::Keyed,
            BytesAs::Base64,
            r#"[{"some":null},"none","aGn/"]"#,
        ),
    ] {
        let spelling = Spelling::User(variants, bytes);
        assert_eq!(write(&value, CompactFormatter, spelling), text);
    }
}

#[test]
fn user_text_is_serde_jsons_compact_and_pretty() {
    let value = FOValue::Map {
        entries: vec![
            (
                "a".into(),
                FOValue::List {
                    items: vec![
                        FOValue::Int { value: 1 },
                        FOValue::Float {
                            value: Finite::new(2.5).unwrap(),
                        },
                        FOValue::Bool { value: false },
                        FOValue::Unit,
                    ]
                    .into(),
                },
            ),
            (
                "b".into(),
                FOValue::String {
                    value: "x\n\"y".into(),
                },
            ),
            (
                "c".into(),
                FOValue::Variant {
                    label: "some".into(),
                    payload: Some(FOValue::Int { value: 3 }.into()),
                },
            ),
            (
                "d".into(),
                FOValue::List {
                    items: Items::default(),
                },
            ),
            (
                "e".into(),
                FOValue::Map {
                    entries: Entries::default(),
                },
            ),
        ]
        .into(),
    };
    let json = serde_json::json!({"a": [1, 2.5, false, null], "b": "x\n\"y", "c": {"some": 3}, "d": [], "e": {}});
    let spelling = Spelling::User(VariantsAs::Keyed, BytesAs::Base64);
    assert_eq!(
        write(&value, CompactFormatter, spelling),
        serde_json::to_string(&json).unwrap()
    );
    assert_eq!(
        write(&value, PrettyFormatter::new(), spelling),
        serde_json::to_string_pretty(&json).unwrap()
    );
}
