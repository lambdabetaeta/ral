//! How long something took, in prose.

use jiff::fmt::friendly::{Designator, Spacing, SpanPrinter};
use std::time::Duration;

/// How long something took, in prose: `47 secs`, `1 min 12 secs`, `1 hr 3 mins`.
/// Whole seconds — a runtime is not a stopwatch reading — and jiff balances
/// the units up to hours on its own.
pub fn elapsed_phrase(elapsed: Duration) -> String {
    static PRINTER: SpanPrinter = SpanPrinter::new()
        .designator(Designator::Short)
        .spacing(Spacing::BetweenUnitsAndDesignators);
    PRINTER.unsigned_duration_to_string(&Duration::from_secs(elapsed.as_secs()))
}
