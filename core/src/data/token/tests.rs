use super::*;
use crate::test_helper::deep::{
    DEPTH, deep_list, deep_map, deep_mixed, deep_spine, on_a_small_stack,
};

const BUILDERS: [fn(usize) -> FOValue; 4] = [deep_list, deep_map, deep_spine, deep_mixed];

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

fn rebuilt(value: &FOValue) -> FOValue {
    let Ok(value) = assemble(
        value
            .tokens()
            .map(|token| Ok::<_, Infallible>(token.owned())),
    );
    value
}

/// One of every token kind.
fn every_kind() -> FOValue {
    FOValue::Map {
        entries: vec![
            ("unit".into(), FOValue::Unit),
            (
                "list".into(),
                FOValue::List {
                    items: vec![
                        FOValue::Bool { value: false },
                        FOValue::Int { value: -7 },
                        FOValue::Float {
                            value: Finite::new(0.5).expect("finite"),
                        },
                        FOValue::String { value: "s".into() },
                        FOValue::Bytes { value: vec![1, 2] },
                    ]
                    .into(),
                },
            ),
            (
                "tag".into(),
                FOValue::Variant {
                    label: "outer".into(),
                    payload: Some(
                        FOValue::Variant {
                            label: "bare".into(),
                            payload: None,
                        }
                        .into(),
                    ),
                },
            ),
        ]
        .into(),
    }
}

#[test]
fn deep_values_clone_compare_print_and_drop_in_constant_stack() {
    on_a_small_stack(|| {
        for (build, head) in BUILDERS.into_iter().zip([
            "[List(1), List(1), ",
            "[Map(1), Key(\"a\"), Map(1), ",
            "[Tag(\"t\"), Tag(\"t\"), ",
            "[Map(2), Key(\"duplicate\"), Int(1), Key(\"duplicate\"), List(1), ",
        ]) {
            let value = build(DEPTH);
            let mut other = build(DEPTH);
            assert!(value.clone() == value, "a deep clone is equal");
            *innermost(&mut other) = FOValue::Int { value: 42 };
            assert!(value != other, "a difference at the foot is seen");
            assert!(format!("{value:?}").starts_with(head));
        }
    });
}

#[test]
fn assemble_inverts_tokens() {
    on_a_small_stack(|| {
        for value in BUILDERS
            .map(|build| build(DEPTH))
            .into_iter()
            .chain([every_kind()])
        {
            assert!(rebuilt(&value) == value, "assemble inverts tokens");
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
