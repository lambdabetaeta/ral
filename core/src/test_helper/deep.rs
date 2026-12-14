//! Data nested [`DEPTH`] deep, each builder a fold, and a stack on which a
//! walk that recursed through it would overflow.

use crate::data::{Entries, FOValue, Finite, Items};

/// Deeper than any recursion over a value survives on [`on_a_small_stack`].
pub const DEPTH: usize = 200_000;

/// `f` on a thread of Rust's default spawned stack, 2 MiB.
///
/// # Panics
/// If `f` panics, a stack overflow aborting the process instead.
pub fn on_a_small_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn_scoped(scope, f)
            .expect("a test thread spawns")
            .join()
            .expect("the work finishes")
    })
}

/// `[[…[]…]]`: `n` lists.
#[must_use]
pub fn deep_list(n: usize) -> FOValue {
    let empty = FOValue::List {
        items: Items::default(),
    };
    (1..n).fold(empty, |inner, _| FOValue::List {
        items: vec![inner].into(),
    })
}

/// `[a: [a: …[:]…]]`: `n` maps.
#[must_use]
pub fn deep_map(n: usize) -> FOValue {
    let empty = FOValue::Map {
        entries: Entries::default(),
    };
    (1..n).fold(empty, |inner, _| FOValue::Map {
        entries: vec![("a".into(), inner)].into(),
    })
}

/// `` `t `t … `t ``: `n` tags, bare at the bottom.
#[must_use]
pub fn deep_spine(n: usize) -> FOValue {
    let bare = FOValue::Variant {
        label: "t".into(),
        payload: None,
    };
    (1..n).fold(bare, |inner, _| FOValue::Variant {
        label: "t".into(),
        payload: Some(inner.into()),
    })
}

/// `n` levels cycling a list, a map with a repeated key and a tag, around a
/// list of one of every scalar and a bare tag.
///
/// # Panics
/// Never: every scalar is in range.
#[must_use]
pub fn deep_mixed(n: usize) -> FOValue {
    let leaves = FOValue::List {
        items: vec![
            FOValue::Unit,
            FOValue::Bool { value: true },
            FOValue::Int { value: i64::MIN },
            FOValue::Float {
                value: Finite::new(-0.0).expect("-0.0 is finite"),
            },
            FOValue::String {
                value: "leaf".into(),
            },
            FOValue::Bytes {
                value: vec![0, 128, 255],
            },
            FOValue::Variant {
                label: "bare".into(),
                payload: None,
            },
        ]
        .into(),
    };
    (0..n).fold(leaves, |value, depth| match depth % 3 {
        0 => FOValue::List {
            items: vec![value].into(),
        },
        1 => FOValue::Map {
            entries: vec![
                ("duplicate".into(), FOValue::Int { value: 1 }),
                ("duplicate".into(), value),
            ]
            .into(),
        },
        _ => FOValue::Variant {
            label: "nested".into(),
            payload: Some(value.into()),
        },
    })
}
