use super::*;
use crate::data::json::write::{BytesAs, Spelling, VariantsAs};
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
            let spelling = Spelling::User(VariantsAs::Tagged, BytesAs::Ints);
            let text = write(&value, CompactFormatter, spelling);
            assert!(
                parsed(&text).expect("data") == value,
                "deep JSON reads back"
            );
        }
    });
}

#[test]
fn a_number_is_an_int_else_a_finite_float() {
    let refused = |text: &str, cause| {
        assert_eq!(
            parsed(text).unwrap_err(),
            CodecJsonNumberFailure {
                text: text.into(),
                cause
            }
        );
    };
    refused("1e400", JsonValueNumberCause::NonFinite);
    refused("18446744073709551615", JsonValueNumberCause::OutOfI64);
    let float = |text| match parsed(text) {
        Ok(FOValue::Float { value }) => value.get(),
        other => panic!("{text} read as {other:?}"),
    };
    assert_eq!(float("-0").to_bits(), (-0.0_f64).to_bits());
    assert_eq!(float("100000000000000000000"), 1e20);
    assert_eq!(
        parsed("-9223372036854775808").unwrap(),
        FOValue::Int { value: i64::MIN }
    );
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
