use super::super::palette::AgentSlot;
use super::super::rail::{RAIL_SHAPES, span as rail_span};
use super::super::select::{highlight_range, plain_slice};
use super::*;
use ratatui::style::{Modifier, Style};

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

/// What a drag lights is what it copies: a wide glyph with either of its
/// cells, and a combining mark with its base.
#[test]
fn a_selection_copies_what_it_lights() {
    let spans = ["ae\u{301}", "漢b", "c👩‍💻"].map(Span::raw);
    let row = Row::bare(Line::from(spans.to_vec()));
    let origin = u16::try_from(RAIL_W).expect("the margin is two columns");
    for (from, to, copied) in [
        (0, 1, "a"),
        (1, 2, "e\u{301}"),
        (2, 3, "漢"),
        (3, 4, "漢"),
        (3, 6, "漢bc"),
        (5, 4, "b"),
        (3, 3, ""),
        (6, 7, "👩‍💻"),
        (7, 9, "👩‍💻"),
        (8, 9, ""),
    ] {
        let mut lit = row.clone();
        highlight_range(&mut lit, origin + from, origin + to);
        let reversed: String = (lit.content_mut().spans.iter())
            .filter(|span| span.style.add_modifier.contains(Modifier::REVERSED))
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(reversed, copied, "{from}..{to}");
        assert_eq!(plain_slice(&row, origin + from, origin + to), copied);
        assert_eq!(lit.plain(), row.plain());
    }
}
