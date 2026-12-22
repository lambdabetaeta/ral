use super::*;
use crate::test_helper::deep::{
    DEPTH, deep_list, deep_map, deep_mixed, deep_spine, on_a_small_stack,
};

/// The last leaf a pre-order walk meets, reached in a loop.
fn innermost(mut at: &mut FOValue) -> &mut FOValue {
    loop {
        let descends = match &*at {
            FOValue::List { items } => !items.is_empty(),
            FOValue::Map { entries } => !entries.is_empty(),
            FOValue::Variant { payload, .. } => payload.is_some(),
            _ => false,
        };
        if !descends {
            return at;
        }
        at = match at {
            FOValue::List { items } => items.last_mut().expect("a nonempty list"),
            FOValue::Map { entries } => &mut entries.last_mut().expect("a nonempty map").1,
            FOValue::Variant { payload, .. } => payload.as_deref_mut().expect("a payload"),
            _ => unreachable!("only a container descends"),
        };
    }
}

#[test]
fn deep_values_clone_compare_print_and_drop_in_constant_stack() {
    on_a_small_stack(|| {
        for (build, head) in [
            (deep_list as fn(usize) -> FOValue, "[List(1), List(1), "),
            (deep_map, "[Map(1), Key(\"a\"), Map(1), "),
            (deep_spine, "[Tag(\"t\"), Tag(\"t\"), "),
            (
                deep_mixed,
                "[Map(2), Key(\"duplicate\"), Int(1), Key(\"duplicate\"), List(1), ",
            ),
        ] {
            let value = build(DEPTH);
            assert!(value.clone() == value, "a deep clone is equal");
            assert!(format!("{value:?}").starts_with(head));
            let tokens = value
                .tokens()
                .map(|token| Ok::<_, Infallible>(token.owned()));
            let Ok(mut other) = assemble(tokens);
            assert!(other == value, "assemble inverts tokens");
            *innermost(&mut other) = FOValue::Int { value: 42 };
            assert!(value != other, "a difference at the foot is seen");
        }
    });
}

#[test]
fn a_source_error_names_its_token() {
    let tokens = [
        Ok(Token::List(2)),
        Ok(Token::Unit),
        Err("third"),
        Ok(Token::Unit),
    ];
    assert_eq!(assemble::<FOValue, _>(tokens).unwrap_err(), (2, "third"));
}

#[test]
#[should_panic(expected = "a tree walk's tokens spell one value")]
fn a_truncated_stream_is_no_value() {
    let tokens = [Ok::<_, Infallible>(Token::List(2)), Ok(Token::Unit)];
    let _ = assemble::<FOValue, _>(tokens);
}

#[test]
fn a_deep_spine_has_a_short_shape() {
    on_a_small_stack(|| assert!(deep_spine(DEPTH).shape().len() < 100));
}
