use super::*;
use crate::data::json::write::JsonDialect;
use crate::data::json::{JsonDocument, write};
use crate::test_helper::deep::{DEPTH, deep_list, deep_map, on_a_small_stack};
use serde_json::ser::CompactFormatter;

fn parsed(text: &str) -> Result<FOValue, CodecJsonNumberFailure> {
    read(JsonDocument::parse(text.as_bytes()).expect("JSON").root())
}

#[test]
fn deep_documents_are_written_and_read_in_constant_stack() {
    on_a_small_stack(|| {
        for value in [deep_list(DEPTH), deep_map(DEPTH)] {
            let text = write(&value, CompactFormatter, JsonDialect::Codec);
            assert!(
                parsed(&text).expect("data") == value,
                "deep JSON reads back"
            );
        }
    });
}

#[test]
fn a_number_is_an_int_else_a_finite_float() {
    for (text, value) in [
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
        ("-0", 0),
    ] {
        assert_eq!(parsed(text), Ok(FOValue::Int { value }), "{text}");
    }
    for (text, value) in [
        ("-0.0", -0.0_f64),
        ("-0e0", -0.0),
        ("1.0", 1.0),
        ("1e0", 1.0),
        ("1E2", 100.0),
        // serde_json without `float_roundtrip` misses this by the last bit.
        ("6.4708321257442331", 6.470_832_125_744_233),
    ] {
        match parsed(text) {
            Ok(FOValue::Float { value: read }) => {
                assert_eq!(read.get().to_bits(), value.to_bits(), "{text}");
            }
            other => panic!("{text} read as {other:?}"),
        }
    }
    for (text, cause) in [
        ("9223372036854775808", JsonValueNumberCause::OutOfI64),
        ("-9223372036854775809", JsonValueNumberCause::OutOfI64),
        ("18446744073709551615", JsonValueNumberCause::OutOfI64),
        ("18446744073709551616", JsonValueNumberCause::OutOfI64),
        (
            "123456789012345678901234567890",
            JsonValueNumberCause::OutOfI64,
        ),
        (
            "-123456789012345678901234567890",
            JsonValueNumberCause::OutOfI64,
        ),
        ("1e400", JsonValueNumberCause::NonFinite),
    ] {
        let text = text.to_owned();
        assert_eq!(parsed(&text), Err(CodecJsonNumberFailure { text, cause }));
    }
}

#[test]
fn an_object_keeps_its_members_in_order_repeats_included() {
    let value = parsed(r#"{"b":null,"a":[true,"x"],"b":1.5}"#).expect("data");
    let FOValue::Map { entries } = &value else {
        panic!("a map, not {value:?}")
    };
    let keys = entries
        .iter()
        .map(|(key, _)| key.as_str())
        .collect::<Vec<_>>();
    assert_eq!(keys, ["b", "a", "b"]);
    assert_eq!(entries[0].1, FOValue::Unit);
}
