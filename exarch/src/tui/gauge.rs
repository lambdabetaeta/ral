//! Magnitude glyphs: the size bar, the sparkline, the grain run.

use super::palette::SLATE;
use ratatui::{style::Style, text::Span};

/// Width in cells of the header size-bar — the size channel, ordered beside
/// the rail's lightness.
const SIZE_BAR_W: usize = 8;

/// Bucket `magnitude` onto a `log2` scale clamped to `0..=cap`: step `0` at
/// zero, one step per doubling.  The same scale [`super::rail::value_step`]
/// tracks, at coarser resolution.
fn log2_step(magnitude: u32, cap: usize) -> usize {
    let x = u128::from(magnitude) + 1;
    // `log2 x` to the nearest whole number.
    cap.min((2 * x * x).ilog2() as usize / 2)
}

/// The header size-bar: [`SIZE_BAR_W`] cells, `█` filled and `░` empty, in
/// [`SLATE`] so it reads as chrome beside the path or summary, not as content.
pub(super) fn size_bar(magnitude: u32) -> Span<'static> {
    Span::styled(size_bar_text(magnitude), Style::default().fg(SLATE))
}

/// The bar's glyphs alone, for a caller that paints them in its own hue — the
/// metadata matrix's per-agent bar.  One line lights a cell, some 180 all.
pub(super) fn size_bar_text(magnitude: u32) -> String {
    let filled = log2_step(magnitude, SIZE_BAR_W);
    "█".repeat(filled) + &"░".repeat(SIZE_BAR_W - filled)
}

/// Vertical-sparkline glyphs, lowest to highest — one per call in a coalesced
/// run, so the run reads as a bar chart of what each call moved.
const SPARK_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// One call's sparkline glyph, on the size bar's scale at eight steps.  A
/// `None` or empty result still lights the shortest bar, because a call ran.
pub(super) fn spark_glyph(magnitude: Option<u32>) -> char {
    SPARK_GLYPHS[log2_step(magnitude.unwrap_or(0), SPARK_GLYPHS.len() - 1)]
}

/// Width in cells of the header grain run — the grain channel, reading *what
/// kind* of change beside the size-bar's *how much*.
const GRAIN_W: usize = 4;

/// Grain: [`GRAIN_W`] braille cells whose density reads `a / (a + b)` on the
/// ramp `⣿⣶⣤⣀`, in [`SLATE`] so it never collides with a data hue like the
/// `+`/`-` line colours.  Read by the patch header (added over changed) and the
/// thinking header (thought over said — how dearly the answer was bought).
pub(super) fn grain_run(a: u32, b: u32) -> Span<'static> {
    let (a, b) = (u64::from(a), u64::from(b));
    let cell = match (4 * a).checked_div(a + b) {
        None => " ",
        Some(0) => "⣀",
        Some(1) => "⣤",
        Some(2) => "⣶",
        Some(_) => "⣿",
    };
    Span::styled(cell.repeat(GRAIN_W), Style::default().fg(SLATE))
}
