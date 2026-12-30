//! Span-level text primitives: width, wrapping, truncation, washing.

use ral_core::syntax::printable;
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// True when `l` carries no glyphs, so it reads as a vertical gap — the one
/// "this row is a separator" test `md`, `scrollback`, `block` and `group` share.
pub(super) fn is_blank(l: &Line<'_>) -> bool {
    l.spans.iter().all(|s| s.content.trim().is_empty())
}

/// A line's spans joined.  Copy goes through [`super::row::Row::plain`] — a
/// transcript row's margin is a `Row`'s own field, never a span here — so
/// nothing in the app needs this, and it reads bodies for the tests alone.
#[cfg(test)]
pub(super) fn text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// Repaint `row` on background `bg`, keeping every foreground and modifier —
/// the one place a background stratum is laid down.  `fill_to` pads it
/// edge-to-edge as a panel; `None` hugs the spans, for a swatch.
pub(super) fn wash(row: Line<'static>, bg: Color, fill_to: Option<usize>) -> Line<'static> {
    let used: usize = row
        .spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let mut spans: Vec<Span<'static>> = row
        .spans
        .into_iter()
        .map(|s| Span::styled(s.content, s.style.bg(bg)))
        .collect();
    if let Some(w) = fill_to
        && w > used
    {
        spans.push(Span::styled(" ".repeat(w - used), Style::default().bg(bg)));
    }
    Line::from(spans)
}

/// Total display width of a span run, unicode-aware.
pub(super) fn span_run_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(ratatui::prelude::Span::width).sum()
}

/// Truncate a styled span run to `max_w` columns, the last an `…` when
/// anything is dropped.
pub(super) fn truncate_spans(spans: &[Span<'static>], max_w: usize) -> Vec<Span<'static>> {
    if span_run_width(spans) <= max_w {
        return spans.to_vec();
    }
    let Some(budget) = max_w.checked_sub(1) else {
        return Vec::new();
    };
    let mut used = 0;
    let mut fits = |grapheme: &&str| {
        used += grapheme.width();
        used <= budget
    };
    let mut out: Vec<_> = spans
        .iter()
        .map(|s| {
            let kept: String = s.content.graphemes(true).take_while(&mut fits).collect();
            Span::styled(kept, s.style)
        })
        .filter(|s| !s.content.is_empty())
        .collect();
    out.push(Span::raw("…"));
    out
}

/// As [`truncate_spans`], for plain text.
pub(super) fn clip(text: &str, max_w: usize) -> String {
    let spans = truncate_spans(&[Span::raw(text.to_owned())], max_w);
    spans.into_iter().map(|s| s.content).collect()
}

/// `text` cut to `max_w` columns by trading its middle for an `…`, so both
/// ends survive: a name's tail is often what tells it from a sibling.
pub(super) fn elide_middle(text: &str, max_w: usize) -> String {
    if text.width() <= max_w {
        return text.to_string();
    }
    let Some(room) = max_w.checked_sub(1) else {
        return String::new();
    };
    let head = fitting(text.chars(), room / 2);
    let tail: String = fitting(text.chars().rev(), room - room / 2)
        .chars()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

/// The longest run of `chars` at most `room` columns wide.
fn fitting(chars: impl Iterator<Item = char>, room: usize) -> String {
    chars
        .scan(0, |used, ch| {
            *used += ch.width().unwrap_or(0);
            (*used <= room).then_some(ch)
        })
        .collect()
}

/// The run of `spans` grown evenly around `spans[at]` until it fills `width`,
/// each cut side marked by a `…` in `mark`, so the span at `at` stays in view.
/// `at` must index `spans`; it panics otherwise.
pub(super) fn window_around(
    spans: &[Span<'static>],
    at: usize,
    width: usize,
    mark: Style,
) -> Vec<Span<'static>> {
    if span_run_width(spans) <= width {
        return spans.to_vec();
    }
    let budget = width.saturating_sub(4); // `… ` and ` …`
    let (mut lo, mut hi, mut used) = (at, at + 1, spans[at].width());
    loop {
        let left = lo > 0 && used + spans[lo - 1].width() <= budget;
        if left {
            lo -= 1;
            used += spans[lo].width();
        }
        let right = hi < spans.len() && used + spans[hi].width() <= budget;
        if right {
            used += spans[hi].width();
            hi += 1;
        }
        if !left && !right {
            break;
        }
    }
    (lo > 0)
        .then(|| Span::styled("… ", mark))
        .into_iter()
        .chain(spans[lo..hi].iter().cloned())
        .chain((hi < spans.len()).then(|| Span::styled(" …", mark)))
        .collect()
}

/// Fold `(text, style)` fragments into `Line`s, splitting on `\n` — shared by
/// [`super::line::render_text`] and `highlight_ral` in `highlight.rs`, whose one difference is
/// `keep_trailing_blank`: set, a stream ending mid-line still closes with the
/// line in progress; cleared, it mirrors [`str::lines`] and drops it.
pub(super) fn fold_styled_lines(
    fragments: impl Iterator<Item = (String, Style)>,
    keep_trailing_blank: bool,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    for (text, style) in fragments {
        let mut parts = text.split('\n');
        if let Some(first) = parts.next()
            && !first.is_empty()
        {
            cur.push(Span::styled(first.to_string(), style));
        }
        for part in parts {
            lines.push(Line::from(std::mem::take(&mut cur)));
            if !part.is_empty() {
                cur.push(Span::styled(part.to_string(), style));
            }
        }
    }
    if keep_trailing_blank || !cur.is_empty() || lines.is_empty() {
        lines.push(Line::from(cur));
    }
    lines
}

/// `body` folded into the width left of `head`, with `head` on the first row
/// and a blank of its width under every other — the one hanging fold in the
/// kit, shared by an event's remedy, a diff row's text and a labelled field.
/// Style-preserving throughout, so a body may carry any ink its builder gave
/// it, syntax highlighting included.
pub(super) fn hang(
    head: &[Span<'static>],
    body: Vec<Span<'static>>,
    width: usize,
) -> Vec<Line<'static>> {
    let indent = span_run_width(head);
    let body_w = width.saturating_sub(indent).max(8);
    wrap_line(&Line::from(body), body_w)
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let mut spans = if i == 0 {
                head.to_vec()
            } else {
                vec![Span::raw(" ".repeat(indent))]
            };
            spans.extend(row.spans);
            Line::from(spans)
        })
        .collect()
}

/// `line` with a cell for all that it holds: a tab as four blanks, and what else the
/// screen would drop spelled out.
fn inked(line: &Line<'static>) -> Line<'static> {
    let ink = |s: &Span<'static>| {
        let text = s.content.replace('\t', "    ").replace('\n', " ");
        Span::styled(printable(&text), line.style.patch(s.style))
    };
    line.spans.iter().map(ink).collect()
}

/// Lay one logical line out as rows no wider than `width`, word-aware and
/// style-preserving; laying a row out again changes nothing.
///
/// Continuations re-indent to the line's own leading blanks, so a wrapped
/// prompt echo or code row folds under its content rather than sliding to
/// column zero.  A word wider than the column is broken between graphemes.
pub(super) fn wrap_line(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    let line = inked(line);
    if width == 0 || line.width() <= width {
        return vec![line];
    }
    let text = line.spans.iter().flat_map(|s| s.content.chars());
    let indent = text.take_while(|&c| c == ' ').count().min(width / 2);
    let seed = || Vec::from_iter((indent > 0).then(|| Span::raw(" ".repeat(indent))));

    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut row = seed();
    let mut col = indent;
    // Whether a word has landed on this row: a gap before the first is leading
    // whitespace and is dropped; after it, gaps separate words.
    let mut started = false;
    // Whitespace held between words, as style-runs so a styled gap survives.
    let mut gap: Vec<(String, Style)> = Vec::new();
    let mut gap_w = 0;

    for (word, ww) in words(&line.spans) {
        // A whitespace run is held pending, never placed eagerly.
        if word.iter().all(|(s, _)| s.chars().all(char::is_whitespace)) {
            gap = word;
            gap_w = ww;
            continue;
        }
        // Break before a word that overflows, once this row carries one.
        if started && col + gap_w + ww > width {
            rows.push(Line::from(std::mem::replace(&mut row, seed())));
            col = indent;
            started = false;
        }
        let gap = std::mem::take(&mut gap);
        if started {
            row.extend(gap.into_iter().map(|(s, style)| Span::styled(s, style)));
            col += gap_w;
        }
        gap_w = 0;
        for (s, style) in word {
            for g in s.graphemes(true) {
                if started && col + g.width() > width {
                    rows.push(Line::from(std::mem::replace(&mut row, seed())));
                    col = indent;
                }
                push(&mut row, g, style);
                col += g.width();
                started = true;
            }
        }
    }
    if started || rows.is_empty() {
        rows.push(Line::from(row));
    }
    rows
}

/// Append `grapheme`, extending the trailing span when styles match so a word
/// does not fragment into one span per character.
fn push(row: &mut Vec<Span<'static>>, grapheme: &str, style: Style) {
    match row.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(grapheme),
        _ => row.push(Span::styled(grapheme.to_owned(), style)),
    }
}

/// Tokenise a span stream into maximal whitespace / non-whitespace runs with
/// their widths. A word crossing a span boundary keeps each fragment's
/// [`Style`].
fn words(spans: &[Span<'static>]) -> Vec<(Vec<(String, Style)>, usize)> {
    let mut out: Vec<(Vec<(String, Style)>, usize)> = Vec::new();
    // `None` until the first grapheme fixes the run's kind.
    let mut ws: Option<bool> = None;
    for span in spans {
        for g in span.content.graphemes(true) {
            let is_ws = g.chars().all(char::is_whitespace);
            if ws.replace(is_ws) != Some(is_ws) {
                out.push((Vec::new(), 0));
            }
            let (run, run_w) = out.last_mut().expect("a run was opened");
            match run.last_mut() {
                Some((s, st)) if *st == span.style => s.push_str(g),
                _ => run.push((g.to_owned(), span.style)),
            }
            *run_w += g.width();
        }
    }
    out
}

#[cfg(test)]
mod tests;
