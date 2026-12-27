use super::write::JsonDialect;
use super::*;
use crate::data::{Bytes, FOValue, Finite};
use crate::fact::*;
use crate::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};
use crate::test_helper::steps;
use serde::Deserialize;
use serde_json::ser::{CompactFormatter, PrettyFormatter};
use std::collections::BTreeMap;

fn structural<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, DecodeFailure> {
    let document = JsonDocument::parse(text.as_bytes()).unwrap();
    decode_structural(document.root())
}

fn refusal(path: &str, cause: DecodeCause) -> DecodeFailure {
    DecodeFailure {
        path: steps(path),
        cause: Box::new(cause),
    }
}

fn length(expected: u64, got: u64) -> DecodeCause {
    DecodeCause::Length {
        expected: CountRule::Exactly(expected.into()),
        got: got.into(),
    }
}

#[derive(Debug, PartialEq, Deserialize)]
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
    let keys: Vec<_> = members.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, ["n", "n", "big"]);
    assert_eq!(members[0].1.number(), Some("-0"));
    assert_eq!(members[1].1.number(), Some("1.00e+02"));
    assert_eq!(&input[members[1].1.byte_range()], b"1.00e+02");
    assert_eq!(root.source(), &input[1..input.len() - 1]);
}

#[test]
fn syntax_checks_the_entire_input_and_places_its_error() {
    for input in ["null true", "[1,]", "{", r#""\uD800""#] {
        assert!(JsonDocument::parse(input.as_bytes()).is_err(), "{input}");
    }
    let error = JsonDocument::parse(b"[\n  \"\\uD800\"\n]").unwrap_err();
    assert_eq!(error.line, 2u64.into());
    assert!(error.column.to_u64() >= 3);
}

#[test]
fn a_struct_reads_an_object_and_refuses_repeats() {
    let decoded = Product {
        required: 9,
        optional: None,
        defaulted: vec![],
    };
    let text = r#"{"ignored":1,"required":9,"ignored":2}"#;
    assert_eq!(structural::<Product>(text), Ok(decoded));
    let field = String::from;
    for (text, cause) in [
        (
            r#"{"required":9,"required":10}"#,
            DecodeCause::DuplicateField(field("required")),
        ),
        ("{}", DecodeCause::MissingField(field("required"))),
    ] {
        assert_eq!(structural::<Product>(text), Err(refusal("", cause)));
    }
    let array = DecodeCause::JsonShape {
        expected: vec![JsonShape::Object],
        found: JsonShape::Array,
    };
    assert_eq!(
        structural::<Product>("[9,null,[]]"),
        Err(refusal("", array))
    );

    let strict = structural::<Strict>(r#"{"flag":true}"#);
    assert_eq!(strict, Ok(Strict { flag: true }));
    let unknown = DecodeCause::UnknownField {
        field: "other".into(),
        offered: vec!["flag".into()],
    };
    assert_eq!(
        structural::<Strict>(r#"{"flag":true,"other":false}"#),
        Err(refusal("", unknown))
    );
}

#[test]
fn an_enum_reads_its_tag_and_payload_and_is_refused_at_its_path() {
    let pair = || Choice::Pair(3, "x".into());
    let product = Choice::Product { enabled: true };
    for (text, choice) in [
        (r#""Empty""#, Choice::Empty),
        (r#"{"Empty":null}"#, Choice::Empty),
        (r#"{"Pair":[3,"x"]}"#, pair()),
        (r#"{"Product":{"enabled":true}}"#, product),
    ] {
        assert_eq!(structural::<Choice>(text), Ok(choice), "{text}");
    }
    let boolean = DecodeCause::JsonShape {
        expected: vec![JsonShape::Bool],
        found: JsonShape::Number,
    };
    let unknown = DecodeCause::UnknownTag {
        tag: "Unknown".into(),
        offered: ["Empty", "One", "Pair", "Product"].map(Into::into).into(),
    };
    let missing = DecodeCause::MissingField("enabled".into());
    for (text, path, cause) in [
        (
            r#"[{"Product":{"enabled":3}}]"#,
            "0.`Product.enabled",
            boolean,
        ),
        (r#"[{"Product":{}}]"#, "0.`Product", missing),
        (r#"["One"]"#, "0", DecodeCause::MissingPayload("One".into())),
        (r#"["Unknown"]"#, "0", unknown),
        (r"[{}]", "0", length(1, 0)),
        (r#"[{"One":true,"Empty":null}]"#, "0", length(1, 2)),
    ] {
        assert_eq!(
            structural::<Vec<Choice>>(text),
            Err(refusal(path, cause)),
            "{text}"
        );
    }
    for (text, got) in [("[1]", 1), ("[1,2,3]", 3)] {
        assert_eq!(
            structural::<(u8, u8)>(text),
            Err(refusal("", length(2, got)))
        );
    }
}

#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
struct Small(#[allow(dead_code, reason = "shown by `Debug`")] String);

impl TryFrom<String> for Small {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, &'static str> {
        (text.len() < 3).then_some(Self(text)).ok_or("too long")
    }
}

/// A refusal of a type's own reader is one of its words, at its path, and
/// none of ours quotes the input.
#[test]
fn a_types_own_refusal_is_worded_at_its_path() {
    fn refused<T: for<'a> Deserialize<'a> + std::fmt::Debug>(text: &str) -> (String, String) {
        let failure = structural::<BTreeMap<String, T>>(text).unwrap_err();
        let DecodeCause::Refused(why) = *failure.cause else {
            panic!("{text}: {:?}", failure.cause);
        };
        assert!(!why.contains("secret"), "{why}");
        (format!("{:?}", failure.path), why)
    }
    let at = format!("{:?}", steps("k"));
    let says = |why: &str| (at.clone(), why.to_owned());
    assert_eq!(refused::<Small>(r#"{"k":"secret"}"#), says("too long"));
    assert_eq!(
        refused::<char>(r#"{"k":"secret"}"#),
        says("expected a character, got another string")
    );
    assert_eq!(
        refused::<std::num::NonZeroU8>(r#"{"k":0}"#),
        says("expected a nonzero u8, got another number")
    );
    let (_, why) = refused::<FOValue>(r#"{"k":[{"string":"secret"},"unit"]}"#);
    assert!(why.contains("element 1"), "{why}");
}

/// `serde_json::Value` reads the raw-value key's member and stops.
#[test]
fn an_object_is_read_to_its_end_or_refused() {
    let raw = r#"{"$serde_json::private::RawValue":"1"}"#;
    assert_eq!(structural(raw), Ok(serde_json::json!(1)));
    let more = r#"{"$serde_json::private::RawValue":"1","later":2}"#;
    assert_eq!(
        structural::<serde_json::Value>(more),
        Err(refusal("", length(1, 2)))
    );
}

#[test]
fn numbers_are_read_as_serde_json_reads_them() {
    fn agrees<T: for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug>(tokens: &[&str]) {
        for token in tokens {
            let pinned = serde_json::from_str::<T>(token).ok();
            let ty = std::any::type_name::<T>();
            assert_eq!(structural::<T>(token).ok(), pinned, "{token} as {ty}");
        }
    }
    agrees::<i8>(&["-129", "-128", "127", "128", "-0", "1.0", "1e0"]);
    agrees::<i64>(&["-9223372036854775808", "9223372036854775808", "1e2"]);
    agrees::<u64>(&["18446744073709551615", "18446744073709551616", "-1", "-0"]);
    agrees::<i128>(&[
        "-0",
        "170141183460469231731687303715884105727",
        "170141183460469231731687303715884105728",
    ]);
    agrees::<u128>(&[
        "340282366920938463463374607431768211455",
        "340282366920938463463374607431768211456",
    ]);
    agrees::<f32>(&["1e38", "1e39"]);
    agrees::<f64>(&["1e308", "1e309", "1e-999"]);
    agrees::<BTreeMap<u64, bool>>(&[
        r#"{"01":true}"#,
        r#"{"1e0":true}"#,
        r#"{"-0":true}"#,
        r#"{"\u0031":true}"#,
        r#"{"18446744073709551615":true}"#,
    ]);
    let negative_zero = structural::<f64>("-0").unwrap();
    assert_eq!(negative_zero.to_bits(), (-0.0_f64).to_bits());

    let not_integer = DecodeCause::JsonNumber {
        text: "1.00e+2".into(),
        target: JsonNumberTarget::I64,
        cause: JsonNumberFault::NotIntegerRepresentation,
    };
    assert_eq!(structural::<i64>("1.00e+2"), Err(refusal("", not_integer)));
    let key = DecodeCause::JsonMapKey {
        text: "256".into(),
        lexeme: r#""256""#.into(),
        target: JsonNumberTarget::U8,
    };
    assert_eq!(
        structural::<BTreeMap<u8, bool>>(r#"{"256":true}"#),
        Err(DecodeFailure::new(key).field("256"))
    );
}

#[test]
fn an_escaped_string_cannot_be_borrowed() {
    assert_eq!(structural::<&str>(r#""plain""#), Ok("plain"));
    assert_eq!(structural(r#""escaped\n""#), Ok("escaped\n".to_owned()));
    let refused = structural::<&str>(r#""escaped\n""#).unwrap_err();
    let why = "expected a borrowed string, got string";
    assert_eq!(refused.cause.to_string(), why);
}

#[test]
fn base64_is_strict_and_refused_by_its_cause() {
    for (text, expected) in [
        (
            "??",
            Base64Failure::InvalidByte {
                index: 0u64.into(),
                byte: b'?',
            },
        ),
        ("A", Base64Failure::InvalidLength(1u64.into())),
        (
            "Zh==",
            Base64Failure::InvalidLastSymbol {
                index: 1u64.into(),
                byte: b'h',
            },
        ),
        ("Zg", Base64Failure::InvalidPadding),
    ] {
        let refused = Bytes::from_base64(text).unwrap_err();
        assert_eq!(*refused.cause, DecodeCause::Base64(expected));
    }
}

/// One of every kind, a map key repeated and a payload absent.
fn every_kind() -> FOValue {
    let bare = FOValue::Variant {
        label: "bare".into(),
        payload: None,
    };
    FOValue::List {
        items: vec![
            FOValue::Unit,
            FOValue::Bool { value: true },
            FOValue::Int { value: -7 },
            FOValue::Float {
                value: Finite::new(-0.0).unwrap(),
            },
            FOValue::String {
                value: "s\n".into(),
            },
            FOValue::Bytes {
                value: (0..=255).collect(),
            },
            FOValue::Map {
                entries: vec![("k".into(), FOValue::Unit), ("k".into(), bare)].into(),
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
fn a_value_crosses_as_the_list_of_its_tokens() {
    let value = every_kind();
    let bytes = (0..=255).collect::<Vec<u8>>();
    let tokens = serde_json::json!([
        {"list": 8},
        "unit",
        {"bool": true},
        {"int": -7},
        {"float": (-0.0_f64).to_bits()},
        {"string": "s\n"},
        {"bytes": Bytes::from(bytes).to_base64()},
        {"map": 2}, {"key": "k"}, "unit", {"key": "k"}, {"bare": "bare"},
        {"tag": "tag"}, {"int": 1},
    ]);
    assert_eq!(serde_json::to_value(&value).unwrap(), tokens);
    let compact = to_datum_vec(value.clone());
    assert_eq!(compact, serialize_structural(&value, JsonFormat::Compact));
    let raw = RawDatum::from_datum(value.clone());
    assert_eq!(serialize_structural(&raw, JsonFormat::Compact), compact);
    assert_eq!(raw.validate().as_ref(), Ok(&value));
    let pretty = serialize_structural(&value, JsonFormat::Pretty);
    assert_eq!(from_datum_slice::<FOValue>(&pretty).as_ref(), Ok(&value));
    assert_eq!(serde_json::from_slice::<FOValue>(&compact).unwrap(), value);
}

#[test]
fn deep_values_round_trip_as_json() {
    on_a_small_stack(|| {
        let value = deep_mixed(DEPTH);
        for back in [
            RawDatum::from_datum(value.clone()).validate().unwrap(),
            from_datum_slice(&to_datum_vec(value.clone())).unwrap(),
        ] {
            assert!(back == value, "a deep value crosses intact");
        }
    });
}

#[test]
fn a_malformed_json_value_is_refused_at_its_token() {
    let nan = f64::NAN.to_bits();
    let float = format!(r#"[{{"float":{nan}}}]"#);
    let base64 = Base64Failure::InvalidByte {
        index: 0u64.into(),
        byte: b'?',
    };
    let kinds = [
        "unit", "bool", "int", "float", "string", "bytes", "list", "map", "key", "tag", "bare",
    ];
    for (tokens, path, cause) in [
        ("[]", "0", DecodeCause::Token),
        (r#"["unit","unit"]"#, "1", DecodeCause::Token),
        (r#"[{"list":2},"unit"]"#, "2", DecodeCause::Token),
        (
            r#"[{"list":1},{"key":"k"},"unit"]"#,
            "1",
            DecodeCause::Token,
        ),
        (r#"[{"list":0},"unit"]"#, "1", DecodeCause::Token),
        (r#"[{"map":1},"unit"]"#, "1", DecodeCause::Token),
        (r#"[{"map":1},{"key":"k"}]"#, "2", DecodeCause::Token),
        (
            r#"[{"map":1},{"key":"k"},{"key":"k"},"unit"]"#,
            "2",
            DecodeCause::Token,
        ),
        (r#"[{"map":18446744073709551615}]"#, "1", DecodeCause::Token),
        (r#"[{"tag":"t"}]"#, "1", DecodeCause::Token),
        (r#"[{"bare":"t"},"unit"]"#, "1", DecodeCause::Token),
        (
            r#"[{"bogus":1}]"#,
            "0",
            DecodeCause::UnknownTag {
                tag: "bogus".into(),
                offered: kinds.map(String::from).to_vec(),
            },
        ),
        (
            r#"[{"list":1},{"int":[1]}]"#,
            "1.`int",
            DecodeCause::JsonShape {
                expected: vec![JsonShape::Number],
                found: JsonShape::Array,
            },
        ),
        (
            r#"[{"bytes":"??"}]"#,
            "0.`bytes",
            DecodeCause::Base64(base64),
        ),
        (&float, "0.`float", DecodeCause::FiniteBits(nan.into())),
    ] {
        match from_datum_slice::<FOValue>(tokens.as_bytes()) {
            Err(JsonInputFailure::Decode(failure)) => {
                assert_eq!(failure, refusal(path, cause), "{tokens}");
            }
            other => panic!("{tokens} is refused, not {other:?}"),
        }
    }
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
    for (dialect, text) in [
        (
            JsonDialect::Codec,
            r#"[{"tag":"some","payload":null},{"tag":"none"},[104,105,255]]"#,
        ),
        (
            JsonDialect::Legible,
            r#"[{"tag":"some","payload":null},{"tag":"none"},"hi�"]"#,
        ),
        (
            JsonDialect::Conventional,
            r#"[{"some":null},"none","aGn/"]"#,
        ),
    ] {
        assert_eq!(write(&value, CompactFormatter, dialect), text);
    }
}

#[test]
fn user_text_is_serde_jsons_compact_and_pretty() {
    let list = |items: Vec<FOValue>| FOValue::List {
        items: items.into(),
    };
    let float = FOValue::Float {
        value: Finite::new(2.5).unwrap(),
    };
    let scalars = vec![
        FOValue::Int { value: 1 },
        float,
        FOValue::Bool { value: false },
        FOValue::Unit,
    ];
    let text = FOValue::String {
        value: "x\n\"y".into(),
    };
    let value = FOValue::Map {
        entries: vec![
            ("a".into(), list(scalars)),
            ("b".into(), text),
            ("c".into(), list(vec![])),
            (
                "d".into(),
                FOValue::Map {
                    entries: vec![].into(),
                },
            ),
        ]
        .into(),
    };
    let json = serde_json::json!({"a": [1, 2.5, false, null], "b": "x\n\"y", "c": [], "d": {}});
    let dialect = JsonDialect::Conventional;
    assert_eq!(
        write(&value, CompactFormatter, dialect),
        serde_json::to_string(&json).unwrap()
    );
    assert_eq!(
        write(&value, PrettyFormatter::new(), dialect),
        serde_json::to_string_pretty(&json).unwrap()
    );
}

/// A session's record holds floats, which must read back bit for bit.
#[test]
fn a_structurally_read_float_is_the_one_written() {
    let mut bits = 1_u64;
    for _ in 0..10_000 {
        bits = bits.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        let float = f64::from_bits(bits);
        if float.is_finite() {
            let text = format!("{float:e}");
            assert_eq!(
                structural::<f64>(&text).map(f64::to_bits),
                Ok(bits),
                "{text}"
            );
        }
    }
}
