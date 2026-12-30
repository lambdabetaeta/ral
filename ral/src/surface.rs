//! Surfaced values ral's front-ends print themselves: a watched worker's
//! lines, and at the REPL the note a value of no known class is dropped with.

use ral_core::data::datum::{Datum as _, untag};
use ral_core::shell::runtime::Surfaced;

/// A watched line as it is printed, if `v` is one.
pub(crate) fn watch_line(v: &Surfaced) -> Option<String> {
    match v {
        Surfaced::Watch(w) => Some(format!("[{}] {}", w.label, w.line)),
        _ => None,
    }
}

/// The note `v` is dropped with; none for an observation, which neither
/// front-end renders by choice.
pub(crate) fn dropped(v: &Surfaced) -> Option<String> {
    let value = match v {
        Surfaced::Observed(_) => return None,
        Surfaced::Script(value) | Surfaced::Host(value) => value.clone(),
        fact => fact.clone().encode(),
    };
    let class = match untag(&value) {
        Some((label, _)) => format!("`{label}"),
        None => value.shape(),
    };
    Some(format!(
        "note: dropped a surfaced value ({class}): this front-end renders no such value"
    ))
}
