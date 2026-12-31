//! One post as the board's dialog draws it: its header, its body and its age.

use super::super::md::render_md;
use super::super::palette::{AgentSlot, CYAN, ORANGE, SLATE};
use super::super::text::{cells, hang_rows, span_run_width, truncate_spans, wrap_line};
use crate::clock::hms;
use crate::record::Audience;
use crate::record::posting::tagged;
use crate::window::Posting;
use ral_core::data::FOValue;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::syntax::printable;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, StyledGrapheme};

/// The rows of a text that a timeline shows; one more is shown rather than counted.
const SHOWN: usize = 8;

pub(super) fn rows(post: &Posting, width: usize, whole: bool) -> Vec<Line<'static>> {
    let columns = u16::try_from(width).unwrap_or(u16::MAX);
    let rows = render_md(post.text.trim_end(), columns, 0);
    let mut rows: Vec<_> = rows.into_iter().map(|row| inked(row, post)).collect();
    if !whole && rows.len() > SHOWN + 1 {
        let note = format!("⋯ {} more rows · enter", rows.len() - SHOWN);
        rows.truncate(SHOWN);
        rows.push(Line::styled(note, Style::default().fg(SLATE)));
    }
    rows.extend((post.value.iter()).flat_map(|value| value_rows(value, width, whole)));
    rows
}

pub(super) fn header(post: &Posting, width: usize, now: u64) -> Line<'static> {
    let slate = Style::default().fg(SLATE);
    let right = format!("{} · {}", post.id, age(post, now));
    let private = (post.audience == Audience::Private)
        .then(|| Span::styled("  private", Style::default().fg(ORANGE)));
    let taken = cells(&right) + 2 + private.as_ref().map_or(0, |span| cells(&span.content));
    let mut room = width.saturating_sub(taken);
    let mut cut = |text: String, style| {
        let spans = truncate_spans(&[Span::styled(text, style)], room);
        room -= span_run_width(&spans);
        spans
    };

    let hue = AgentSlot::of(post.author).hue();
    let name = format!("● {}", printable(&post.name));
    let mut spans = cut(name, Style::default().fg(hue).add_modifier(Modifier::BOLD));
    spans.extend(private);
    let answered = post.answers.and_then(|(_, post)| post);
    let rest: String = (answered.map(|id| format!("  ↳{id}")).into_iter())
        .chain(post.mentions.keys().map(|name| format!("  @{name}")))
        .chain(post.themes.iter().map(|theme| format!("  #{theme}")))
        .collect();
    spans.extend(cut(printable(&rest), slate));
    let gap = width.saturating_sub(span_run_width(&spans) + cells(&right));
    spans.extend([Span::raw(" ".repeat(gap)), Span::styled(right, slate)]);
    Line::from(spans)
}

pub(super) fn age(post: &Posting, now: u64) -> String {
    let age = hms(now.saturating_sub(post.at_ms) / 1000);
    age.split(' ').next().unwrap_or_default().into()
}

/// `row` with the tags inked that the post itself has.
fn inked(row: Line<'static>, post: &Posting) -> Line<'static> {
    let text: String = row.spans.iter().map(|span| span.content.as_ref()).collect();
    let tags = tagged(&text).filter(|&(_, name, word)| {
        if name {
            post.mentions.contains_key(word)
        } else {
            post.themes.contains(&word.to_lowercase())
        }
    });
    let tags: Vec<_> = tags.map(|(at, ..)| at).collect();
    if tags.is_empty() {
        return row;
    }
    let mut at = 0;
    let ink = |letter: StyledGrapheme<'_>| {
        let tag = tags.iter().any(|tag| tag.contains(&at));
        at += letter.symbol.len();
        let fg = if tag { Some(CYAN) } else { letter.style.fg };
        Span::styled(letter.symbol.to_owned(), Style { fg, ..letter.style })
    };
    (row.styled_graphemes(Style::default())).map(ink).collect()
}

/// The value on one row, or `whole` and hung under its mark.
fn value_rows(value: &FOValue, width: usize, whole: bool) -> Vec<Line<'static>> {
    let slate = Style::default().fg(SLATE);
    // More than a row can show, so that a huge value costs nothing.
    let few = 4 * width;
    let params = PrintParams {
        max_width: width.saturating_sub(2),
        max_string: if whole { 0 } else { few },
        // Each level may be laid out twice, so the depth has a bound even when whole.
        max_depth: 16,
        min_quote_hashes: 0,
        quote_bytes: true,
        max_bytes: if whole { usize::MAX } else { few },
    };
    let printed = pretty_print(value, &params);
    if whole {
        hang_rows(&[Span::styled("▾ ", slate)], width, |room| {
            let wrapped = |line: &str| wrap_line(&Line::styled(line.to_owned(), slate), room);
            printed.lines().flat_map(wrapped).collect()
        })
    } else {
        let words: Vec<_> = printed.split_whitespace().collect();
        let row = format!("▸ {}", words.join(" "));
        vec![Line::styled(printable(&row), slate)]
    }
}
