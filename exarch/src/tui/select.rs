//! Drag-selection geometry, in text-area cell columns: `render::paint_selection`
//! reverse-videos a live drag through [`highlight_range`], and
//! `Scrollback::selection_text` copies the released text through [`plain_slice`].
//!
//! Both read one range, [`selected`], so what is lit is what is copied.  A
//! [`Row`]'s margin is a field rather than a leading span, so subtracting
//! [`RAIL_W`] is exact on every row — head, continuation and blank alike — and
//! no selection can reach the chrome whatever the row is made of.  The range
//! stops at a short line's end, which is how the callers spell `u16::MAX` as
//! "to end of row".
use super::palette::RAIL_W;
use super::row::Row;
use super::scrollback::RowPos;
use ratatui::{style::Modifier, text::Span};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A buffer cell: a transcript row and a text-area column (0 = left edge).
/// The derived order is row-major, so `min`/`max` sort a selection.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Cell {
    pub(super) at: RowPos,
    pub(super) col: u16,
}

/// The bytes of `row`'s content between two screen cell columns, in either
/// order.  A wide glyph is in, whole, with either of its cells.
fn selected(row: &Row, a: u16, b: u16) -> Range<usize> {
    let content = |cell: u16| usize::from(cell).saturating_sub(RAIL_W);
    let (lo, hi) = (content(a.min(b)), content(a.max(b)));
    if lo == hi {
        return 0..0;
    }
    let text = row.plain();
    let (mut from, mut cell) = (text.len(), 0);
    for (i, glyph) in text.grapheme_indices(true) {
        // The screen gives a control character no cell.
        if glyph.contains(char::is_control) {
            continue;
        }
        if cell >= hi {
            return from.min(i)..i;
        }
        cell += glyph.width();
        if cell > lo {
            from = from.min(i);
        }
    }
    from..text.len()
}

/// Copyable text of `row` between two screen cell columns, in either order.
pub(super) fn plain_slice(row: &Row, start_cell: u16, end_cell: u16) -> String {
    row.plain()[selected(row, start_cell, end_cell)].to_owned()
}

/// Reverse-video what [`plain_slice`] would copy, splitting any span that
/// straddles an edge.  The margin is untouched by construction.
pub(super) fn highlight_range(row: &mut Row, start_cell: u16, end_cell: u16) {
    let Range { start, end } = selected(row, start_cell, end_cell);
    let content = row.content_mut();
    let mut at = 0;
    let mut spans = Vec::new();
    for span in &content.spans {
        let len = span.content.len();
        let [from, to] = [start, end].map(|edge| edge.clamp(at, at + len) - at);
        let lit = span.style.add_modifier(Modifier::REVERSED);
        for (part, style) in [
            (0..from, span.style),
            (from..to, lit),
            (to..len, span.style),
        ] {
            if !part.is_empty() {
                spans.push(Span::styled(span.content[part].to_owned(), style));
            }
        }
        at += len;
    }
    content.spans = spans;
}
