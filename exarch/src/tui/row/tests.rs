use super::super::palette::AgentSlot;
use super::super::rail::{RAIL_SHAPES, span as rail_span};
use super::super::select::plain_slice;
use super::*;
use ratatui::style::Style;

/// `Row::new` asserts the gutter width; every shape must pass it.
#[test]
fn every_rail_shape_is_a_legal_gutter() {
    for &(kind, _) in RAIL_SHAPES {
        let _ = Row::new(rail_span(kind, AgentSlot(0), None), Line::default());
    }
}

/// Content column zero is the same screen cell on every row, so a drag
/// copies the text under the pointer.
#[test]
fn every_margin_encoding_shares_one_content_origin() {
    let content = || Line::from(Span::raw("abcdefgh"));
    let rows = [
        Row::new(Span::styled("▎ ", Style::default()), content()),
        Row::bare(content()),
        Row::new(Span::styled("──", Style::default()), content()),
    ];
    let origin = u16::try_from(RAIL_W).expect("the margin is two columns");
    for row in &rows {
        let copied = plain_slice(row, origin, origin + 4);
        assert_eq!(copied, "abcd", "{:?}", row.gutter());
    }
}

/// A selection ending on a combining mark's cell must not drop the mark.
#[test]
fn plain_slice_keeps_a_trailing_combining_mark() {
    let row = Row::bare(Line::from(Span::raw("e\u{301}bc")));
    let origin = u16::try_from(RAIL_W).expect("the margin is two columns");
    assert_eq!(plain_slice(&row, origin, origin + 1), "e\u{301}");
}
