//! Field readers the card decoders share: each lifts one field out of a
//! surfaced record, answering `None` on absence or wrong shape, so a malformed
//! record costs a field rather than the decode.

use ral_core::data::FOValue;
use ral_core::data::datum::untag;

/// `v` when it is a record, so a field lookup can follow.
pub(super) fn record(v: &FOValue) -> Option<&FOValue> {
    matches!(v, FOValue::Map { .. }).then_some(v)
}

pub(super) fn str_field(m: &FOValue, field: &str) -> Option<String> {
    m.field(field)?.as_str().map(str::to_owned)
}

/// Text to be read: a value of another shape is printed, not dropped.
pub(super) fn text(v: &FOValue) -> String {
    v.as_str().map_or_else(|| shown(v), str::to_owned)
}

pub(super) fn text_field(m: &FOValue, field: &str) -> Option<String> {
    m.field(field).map(text)
}

/// A magnitude — a `Measure` bound, a hunk's start line — clamped into `u32`.
pub(super) fn count_field(m: &FOValue, field: &str) -> Option<u32> {
    let n = m.field(field)?.as_int()?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value pre-clamped to [0, u32::MAX]"
    )]
    let clamped = n.clamp(0, i64::from(u32::MAX)) as u32;
    Some(clamped)
}

/// A list field's items; empty when absent or not a list.
pub(super) fn items<'a>(m: &'a FOValue, field: &str) -> &'a [FOValue] {
    m.field(field)
        .and_then(FOValue::as_list)
        .unwrap_or_default()
}

/// The first of `fields` in `m` that holds text.
fn text_in(m: &FOValue, fields: &[&'static str]) -> Option<&'static str> {
    let text = |field: &&str| matches!(m.field(field), Some(FOValue::String { .. }));
    fields.iter().copied().find(text)
}

/// The number field of the card or edit `v` that holds text.  Such a value is
/// refused where it is written; all else malformed is left to the total decode.
pub(crate) fn text_for_number(v: &FOValue) -> Option<&'static str> {
    match untag(v)? {
        ("card", Some(FOValue::List { items })) => items.iter().find_map(in_mark),
        ("card", Some(mark)) => in_mark(mark),
        ("edit", Some(diff)) => in_diff(diff),
        _ => in_mark(v),
    }
}

fn in_mark(v: &FOValue) -> Option<&'static str> {
    const READOUT: [&str; 2] = ["value", "max"];
    match untag(v)? {
        ("measure", Some(m)) => text_in(m, &READOUT),
        ("fields", Some(m)) => items(m, "rows")
            .iter()
            .filter_map(|row| match untag(row.field("value")?)? {
                ("measure", readout) => readout,
                _ => None,
            })
            .find_map(|readout| text_in(readout, &READOUT)),
        ("diff", Some(m)) => in_diff(m),
        _ => None,
    }
}

fn in_diff(m: &FOValue) -> Option<&'static str> {
    text_in(m, &["added", "removed"]).or_else(|| {
        items(m, "hunks")
            .iter()
            .find_map(|hunk| text_in(hunk, &["old", "new"]))
    })
}

/// `v` in ral's own syntax: what an unreadable mark degrades to.
pub(super) fn shown(v: &FOValue) -> String {
    ral_core::Value::from(v.clone()).to_string()
}
