//! How a worker's completion reads.

use jiff::fmt::friendly::{Designator, Spacing, SpanPrinter};
use ral_core::shell::runtime::Done;
use std::time::Duration;

use super::{Role, Span};

/// How long something took, in prose: `47 secs`, `1 min 12 secs`, `1 hr 3 mins`.
/// Whole seconds — a runtime is not a stopwatch reading — and jiff balances
/// the units up to hours on its own.
pub fn elapsed_phrase(elapsed: Duration) -> String {
    static PRINTER: SpanPrinter = SpanPrinter::new()
        .designator(Designator::Short)
        .spacing(Spacing::BetweenUnitsAndDesignators);
    PRINTER.unsigned_duration_to_string(&Duration::from_secs(elapsed.as_secs()))
}

/// How a settled worker reads: its id and title, how long it ran, and muted
/// prose around the outcome.
pub fn settled_spans(
    id: Option<u64>,
    title: &str,
    elapsed: Option<Duration>,
    outcome: &Done,
) -> Vec<Span> {
    let (how, detail) = outcome.parts();
    let role = if matches!(outcome, Done::Ok(())) {
        Role::Ok
    } else {
        Role::Bad
    };
    let mut spans = vec![
        Span::new(Role::Muted, "errand"),
        Span::new(
            Role::Path,
            id.map_or_else(String::new, |id| format!(" #{id}")),
        ),
        Span::new(Role::Muted, " ("),
        Span::new(Role::Strong, title),
        Span::new(Role::Muted, ") finished"),
    ];
    if let Some(elapsed) = elapsed {
        spans.push(Span::new(
            Role::Muted,
            format!(" after {}", elapsed_phrase(elapsed)),
        ));
    }
    spans.extend([
        Span::new(Role::Muted, " ("),
        Span::new(role, how.into_owned()),
        Span::new(Role::Muted, ")"),
    ]);
    if let Some(detail) = detail {
        spans.push(Span::new(Role::Muted, format!(": {detail}")));
    }
    spans
}

/// [`settled_spans`] flattened, for the two sinks that have no ink to spend:
/// the headless stderr tee and the model's wake-up notice (`surface_notice` in
/// `bus/post.rs`).
pub fn settled_text(
    id: Option<u64>,
    title: &str,
    elapsed: Option<Duration>,
    outcome: &Done,
) -> String {
    settled_spans(id, title, elapsed, outcome)
        .iter()
        .map(|s| s.text.as_str())
        .collect()
}
