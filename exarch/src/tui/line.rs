//! Line builders: each returns `Vec<Line<'static>>` ready for the scrollback,
//! drawing colour and width from [`super::palette`].  [`super::App::commit`]
//! calls in here to turn a typed [`crate::card::Card`] into rows.
//!
//! No builder here draws a rail glyph: `Block::railed` in `block.rs` sets it
//! on the first content row, so a selection through a block copies clean.

use super::dial::Detail;
use super::gauge::{SIZE_BAR_W, grain_run, size_bar};
use super::highlight::highlight_ral;
use super::palette::{Col, LIME, PROMPT_INK, RAIL_W, SLATE, content_w, span_style};
use super::row::Row;
use super::text::{fold_styled_lines, hang, span_run_width, truncate_spans, wrap_line};
use crate::card::{
    Card, Field as CardField, FieldVal, Mark, Measure, Readout as CardReadout, Role,
    Span as CardSpan,
};
use crate::provider;
use crate::record::fault::Remedy;
use crate::record::{Event, Sign};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// A group's collapsed thinking header: the deliberation grain beside a
/// [`size_bar`] of the thinking's own bulk.  The committed text and the open
/// line `Scrollback::live_tail` draws render through here alike, so the
/// provisional header cannot drift from the one the block commits to.
pub(super) fn thinking_header(
    think_chars: u32,
    think_lines: u32,
    say_chars: u32,
) -> Vec<Line<'static>> {
    vec![
        Line::default(),
        Line::from(vec![
            grain_run(think_chars, say_chars),
            Span::raw(" "),
            size_bar(think_lines),
        ]),
    ]
}

// ── Public line builders ─────────────────────────────────────────────────────

/// Scrollback echo of the human's turn, tinted [`PROMPT_INK`] — a quiet island
/// in the machine's chromatic stream, since the agents own the matrix hues.  No
/// background band: background is the machine's ([`super::palette::CODE_BG`])
/// and reverse video is the selection's.  `block.rs` lays a [`prompt_fence`] above the first row.
pub(super) fn user_prompt(s: &str) -> Vec<Line<'static>> {
    let ink = Style::default().fg(PROMPT_INK);
    s.lines()
        .map(|l| Line::from(Span::styled(l.to_string(), ink)))
        .collect()
}

/// The human turn's opening mark: a full-width rule in [`PROMPT_INK`].  A
/// boundary drawn as a line rather than a region, so background stays free to
/// mean "machine".  The one row whose margin is not blank chrome but part of
/// the mark itself: a rule that stopped short of the edge would read as a rail
/// glyph beside a shorter rule.
pub(super) fn prompt_fence(width: u16) -> Row {
    let ink = Style::default().fg(PROMPT_INK);
    Row::new(
        Span::styled("─".repeat(RAIL_W), ink),
        Line::from(Span::styled("─".repeat(content_w(width).into()), ink)),
    )
}

/// Tool-call header rows: the slate `label`, continuations wrapped under its
/// own column, and `size` as a trailing [`size_bar`] — the collapsed header
/// *is* the call's summary, so the bar is its readout.  `None` for the expanded
/// and static headers, which have a body to speak for them.
fn tool_call_header(label: &str, size: Option<u32>, width: u16) -> Vec<Line<'static>> {
    // Reserve the bar's gutter so the label wraps before it: pinning the bar to
    // a fixed right column is what makes magnitudes comparable down the page,
    // so it must never spill onto a wrapped row.
    let bar_w = if size.is_some() {
        UnicodeWidthStr::width("  ") + SIZE_BAR_W
    } else {
        0
    };
    let body_w = (width as usize).saturating_sub(bar_w).max(8);
    let mut rows = wrap_line(
        &Line::from(Span::styled(label.to_string(), Style::default().fg(SLATE))),
        body_w,
    );
    if let Some(magnitude) = size {
        rows[0].spans.extend([Span::raw("  "), size_bar(magnitude)]);
    }
    rows
}
/// A summary-less tool call: a call that stated no intent, so the script it
/// ran is all there is to show.  `cmd`'s first line is the label, any
/// remainder follows indented.
pub(super) fn tool_call_static(cmd: &str, width: u16) -> Vec<Line<'static>> {
    let mut ls = vec![Line::default()];
    ls.extend(tool_call_header(
        cmd.lines().next().unwrap_or(""),
        None,
        width,
    ));
    for l in cmd.lines().skip(1) {
        let row = Line::from(vec![
            Span::raw("  "),
            Span::styled(l.to_string(), Style::default().fg(SLATE)),
        ]);
        ls.extend(wrap_line(&row, width.into()));
    }
    ls
}

/// An event: its head, what is beneath it, and its remedy.
pub(super) fn event(event: &Event, width: u16, at: Detail) -> Vec<Line<'static>> {
    let mut out = vec![Line::default()];
    out.extend(
        render_text(&event.head)
            .iter()
            .flat_map(|l| wrap_line(l, width.into())),
    );
    out.extend(beneath(event, width.into(), at));
    if let Some(remedy) = event.remedy {
        let dim = Style::default().fg(SLATE).add_modifier(Modifier::DIM);
        let text = match remedy {
            Remedy::Reroute => "/model to pick an endpoint or model with a larger window?",
            Remedy::RaiseMaxTokens => {
                "restart with --max-tokens N, or split the turn into smaller writes?"
            }
            Remedy::SignIn => "/providers to replace the key, or /login to sign in again?",
            Remedy::AskAgain => "send a message to go on from here, once the service answers?",
        };
        out.extend(hang(
            &[Span::styled("  ↳ ", dim)],
            vec![Span::styled(text, dim)],
            width.into(),
        ));
    }
    out
}

/// Whether what is beneath `event` is one row below `Full`: an act's, whose
/// script says the rest, unless it is a path.
pub(super) fn folds(event: &Event) -> bool {
    event.sign == Sign::Out
        && matches!(event.beneath.first(), Some(Mark::Text { spans })
            if spans.iter().all(|s| s.role != Some(Role::Path)))
}

/// The rows beneath `event`'s head.
fn beneath(event: &Event, width: usize, at: Detail) -> Vec<Line<'static>> {
    let cols = Cols::of(&event.beneath);
    let mut out = Vec::new();
    for mark in &event.beneath {
        let Mark::Text { spans } = mark else {
            out.extend(render_mark(mark, cols, width, at));
            continue;
        };
        let lines = match spans.as_slice() {
            [code] if code.role == Some(Role::Code) => highlight_ral(&code.text),
            _ => render_text(spans),
        };
        if at < Detail::Full && folds(event) {
            let mut first = lines.first().map_or_default(|l| l.spans.clone());
            if lines.len() > 1 {
                first.push(Span::raw("…"));
            }
            out.push(Line::from(truncate_spans(&first, width)));
        } else {
            out.extend(lines.iter().flat_map(|l| wrap_line(l, width)));
        }
    }
    out
}

// ── Card rendering ───────────────────────────────────────────────────────────

/// The columns every field row of one card shares: the widest label, and the
/// widest measure readout.  Measured over the whole card rather than each mark,
/// so two accounts' rations line up instead of each section starting afresh.
#[derive(Clone, Copy, Default)]
struct Cols {
    label: Col,
    readout: Col,
}

impl Cols {
    /// Every mark is asked what it places in the shared columns, exhaustively:
    /// a mark added to the set must answer here as it must in [`render_mark`],
    /// or it would draw rows the card never measured.
    fn of(marks: &[Mark]) -> Self {
        let mut cols = Self::default();
        for mark in marks {
            match mark {
                Mark::Measure(m) => cols.readout = cols.readout.seeing(&m.readout.plain()),
                Mark::Fields { rows } => {
                    for row in rows {
                        cols.label = cols.label.seeing(&row.label);
                        if let FieldVal::Readout(r) = &row.value {
                            cols.readout = cols.readout.seeing(&r.plain());
                        }
                    }
                }
                // A diff sets its line numbers in a gutter of its own,
                // measured over its own hunks: that column belongs to the patch
                // block, not to the card.  Prose and bytes place nothing.
                Mark::Diff { .. } | Mark::Text { .. } | Mark::Raw { .. } => {}
            }
        }
        cols
    }
}

/// The one dispatch every [`Mark`] variant routes through, shared by
/// [`render_card_unframed`] and [`render_framed`], so a new variant cannot be
/// connected to one interpreter and forgotten in the other.  Every arm lays out
/// at `width`, so a mark's rows are already the rows it is shown as.
fn render_mark(mark: &Mark, cols: Cols, width: usize, at: Detail) -> Vec<Line<'static>> {
    match mark {
        Mark::Text { spans } => render_text(spans)
            .iter()
            .flat_map(|l| wrap_line(l, width))
            .collect(),
        Mark::Measure(m) => vec![render_measure(m, cols.readout)],
        Mark::Fields { rows } => render_fields(rows, cols, width),
        Mark::Diff { path, diff } => super::diff::diff_body(path, diff, width, at),
        // Bytes are an image, not an encoding: folding them would be a lie
        // about the payload, so a long row runs past the measure.
        Mark::Raw { bytes } => render_raw(bytes),
    }
}

/// Render a card's marks at `width` without a box. Diff cards already carry the
/// patch rail and line gutters; observation cards fold under their call's
/// intent, where a nested frame would be redundant.
pub(super) fn render_card_unframed(card: &Card, width: usize, at: Detail) -> Vec<Line<'static>> {
    let mut ls = vec![Line::default()];
    let cols = Cols::of(card.marks());
    for mark in card.marks() {
        ls.extend(render_mark(mark, cols, width, at));
    }
    ls
}

/// Left indent of a framed card in the transcript: the frame sits on prose's
/// column, so the text inside lands level with a call's effect rows.  Diff
/// cards render unframed and do not pay this inset.
pub(super) const CARD_INDENT: usize = 2;

/// A card boxed to its natural width at `indent_w`. General surfaced cards and
/// fixed placements use this path; transcript diffs use [`render_card_unframed`].
pub(super) fn render_card_framed(
    card: &Card,
    indent_w: usize,
    width: u16,
    at: Detail,
) -> Vec<Line<'static>> {
    render_framed(card, indent_w, Style::default().fg(SLATE), width, false, at)
}

/// A card whose frame fills its placement's width.
pub(super) fn render_filled_card(
    card: &Card,
    indent_w: usize,
    width: u16,
    at: Detail,
) -> Vec<Line<'static>> {
    render_framed(card, indent_w, Style::default().fg(SLATE), width, true, at)
}

const REGISTER_CARD_MARGIN: usize = 2;

/// A pinned register card, framed in its producing agent's `hue` and filling
/// the inset width.  The hue is the pin's one departure from a plain card:
/// identity the transcript reads off the matrix, a side column must carry.
/// A pin has no `Detail` dial of its own, so it always renders whole.
pub(super) fn render_pin(card: &Card, width: u16, hue: Color) -> Vec<Line<'static>> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "small compile-time constant fits u16"
    )]
    let draw_w = width.saturating_sub(REGISTER_CARD_MARGIN as u16);
    render_framed(
        card,
        REGISTER_CARD_MARGIN,
        Style::default().fg(hue),
        draw_w,
        true,
        Detail::Full,
    )
}

/// The framed-card renderer behind [`render_card_framed`] and [`render_pin`]: a
/// box `indent_w` columns in, drawn in `border`, its marks laid out at the
/// budget `width` leaves inside the frame. `at` reaches only a `diff` mark;
/// every other mark ignores it.
fn render_framed(
    card: &Card,
    indent_w: usize,
    border: Style,
    width: u16,
    fill: bool,
    at: Detail,
) -> Vec<Line<'static>> {
    let indent = " ".repeat(indent_w);
    // Less the indent and the four frame columns (`│ ` … ` │`).
    let max_inner = (width as usize).saturating_sub(indent_w + 4).max(8);

    // A single-line leading text mark lifts into the top rule; anything else
    // leaves no title.  Truncated to the budget, or the rule would outgrow the
    // body rows on a narrow terminal.
    let marks = card.marks();
    let (title, body_marks): (Option<Vec<Span<'static>>>, &[Mark]) = match marks.first() {
        Some(Mark::Text { spans }) => {
            let head = render_text(spans);
            if head.len() == 1 {
                (
                    Some(truncate_spans(&head[0].spans, max_inner.saturating_sub(1))),
                    &marks[1..],
                )
            } else {
                (None, marks)
            }
        }
        _ => (None, marks),
    };

    let mut body: Vec<Line<'static>> = Vec::new();
    let cols = Cols::of(body_marks);
    for mark in body_marks {
        body.extend(render_mark(mark, cols, max_inner, at));
    }
    let wrapped: Vec<Line<'static>> = body.iter().flat_map(|l| wrap_line(l, max_inner)).collect();

    // The widest row, but at least one column past the title so `╭─ title ─╮`
    // always closes.
    let title_w = title.as_deref().map_or(0, span_run_width);
    let title_min = if title.is_some() { title_w + 1 } else { 0 };
    let natural_inner = wrapped
        .iter()
        .map(|l| span_run_width(&l.spans))
        .max()
        .unwrap_or(0)
        .max(title_min)
        .clamp(1, max_inner);
    let inner_w = if fill { max_inner } else { natural_inner };
    let interior = inner_w + 2; // one padding column each side

    let mut out: Vec<Line<'static>> = vec![Line::default()];

    let mut top = vec![Span::raw(indent.clone())];
    if let Some(spans) = &title {
        top.push(Span::styled("╭─ ", border));
        top.extend(spans.iter().cloned());
        let fill = interior.saturating_sub(3 + title_w); // "─ " + title + " "
        top.push(Span::styled(format!(" {}", "─".repeat(fill)), border));
    } else {
        top.push(Span::styled("╭", border));
        top.push(Span::styled("─".repeat(interior), border));
    }
    top.push(Span::styled("╮", border));
    out.push(Line::from(top));

    for row in &wrapped {
        let pad = inner_w.saturating_sub(span_run_width(&row.spans));
        let mut spans = vec![Span::raw(indent.clone()), Span::styled("│ ", border)];
        spans.extend(row.spans.iter().cloned());
        spans.push(Span::raw(" ".repeat(pad + 1)));
        spans.push(Span::styled("│", border));
        out.push(Line::from(spans));
    }

    out.push(Line::from(vec![
        Span::raw(indent),
        Span::styled("╰", border),
        Span::styled("─".repeat(interior), border),
        Span::styled("╯", border),
    ]));
    out
}

/// The register column: each pin framed in `hue` and stacked.  Every framed
/// card leads with a blank, so the stack carries its own gutter; slot keys are
/// identity, never shown — a pinned card carries its own label.
pub(super) fn render_register(pins: &[Arc<Card>], width: u16, hue: Color) -> Vec<Line<'static>> {
    pins.iter()
        .flat_map(|card| render_pin(card, width, hue))
        .collect()
}

/// A `text` mark's roled spans as `Line`s, broken on embedded newlines.
/// Width-folding happens later, in [`wrap_line`].
pub(super) fn render_text(spans: &[CardSpan]) -> Vec<Line<'static>> {
    fold_styled_lines(
        spans
            .iter()
            .map(|cs| (cs.text.clone(), span_style(cs.role))),
        true,
    )
}

/// A `measure` mark as one line: slate label, then the readout and its bar.
fn render_measure(m: &Measure, col: Col) -> Line<'static> {
    let mut spans = vec![
        Span::styled(m.label.clone(), Style::default().fg(SLATE)),
        Span::raw("  "),
    ];
    spans.extend(readout_spans(&m.readout, col));
    Line::from(spans)
}

/// A [`CardReadout`] in the shared figures column, then its bar: bounded
/// (`max` present) a proportional [`progress_bar`], unbounded a `log2`
/// [`size_bar`].
fn readout_spans(r: &CardReadout, col: Col) -> Vec<Span<'static>> {
    let mut spans = vec![
        Span::styled(col.right(&r.plain()), Style::default().fg(Color::White)),
        Span::raw("  "),
    ];
    match r.max {
        Some(max) => spans.extend(progress_bar(r.value, max)),
        None => spans.push(size_bar(r.value)),
    }
    spans
}

/// A proportional `██████░░░░` fill of `done/total`.  `total == 0` reads as no
/// progress rather than a divide by zero.
fn progress_bar(done: u32, total: u32) -> Vec<Span<'static>> {
    const W: u32 = 10;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "value already clamped to W via min"
    )]
    let filled = if total == 0 {
        0
    } else {
        ((u64::from(done) * u64::from(W)) / u64::from(total)).min(u64::from(W)) as u32
    };
    vec![
        Span::styled("█".repeat(filled as usize), Style::default().fg(LIME)),
        Span::styled(
            "░".repeat((W - filled) as usize),
            Style::default().fg(SLATE).add_modifier(Modifier::DIM),
        ),
    ]
}

/// A `fields` mark at `width` — selective alignment: every value lands in one
/// shared column and folds under it, roles bound to ink on the way in.
fn render_fields(rows: &[CardField], cols: Cols, width: usize) -> Vec<Line<'static>> {
    let field_rows: Vec<FieldRow> = rows
        .iter()
        .map(|f| FieldRow {
            label: f.label.clone(),
            value: match &f.value {
                FieldVal::Inline(spans) => spans
                    .iter()
                    .map(|s| Span::styled(s.text.clone(), span_style(s.role)))
                    .collect(),
                FieldVal::Readout(r) => readout_spans(r, cols.readout),
            },
        })
        .collect();
    render_field_rows(&field_rows, cols.label, width)
}

/// A `raw` mark — bytes appended verbatim as lossy UTF-8, unstyled: it is an
/// image, not an encoding, so no role applies.
fn render_raw(bytes: &[u8]) -> Vec<Line<'static>> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|l| Line::from(Span::raw(l.to_string())))
        .collect()
}

/// The permanent usage status bar, styling the pieces
/// [`provider::Usage::parts`] yields.  `Usage`'s own `Display` is the
/// long-form log spelling instead.
pub(super) fn usage_text(usage: &provider::Usage) -> Vec<Span<'static>> {
    let p = usage.parts();
    let s = |b: &str| Span::styled(b.to_string(), Style::default().fg(SLATE));
    let n = |b: String, c: Color| Span::styled(b, Style::default().fg(c));
    let db =
        |b: String, c: Color| Span::styled(b, Style::default().fg(c).add_modifier(Modifier::BOLD));
    let mut sp = vec![
        s("["),
        db(p.input, LIME),
        s(" in/"),
        db(p.output, LIME),
        s(" out"),
    ];
    if let Some((wr, rd)) = p.cache {
        sp.extend([s("/"), n(wr, LIME), s(" wr/"), n(rd, LIME), s(" rd")]);
    }
    sp.extend([s("] · "), db(p.cost, LIME)]);
    sp
}

// ── Internal helpers ─────────────────────────────────────────────────────────

pub(super) fn bold(c: String, col: Color) -> Span<'static> {
    Span::styled(c, Style::default().fg(col).add_modifier(Modifier::BOLD))
}

// ── Aligned-field rendering (the `fields` mark + `/legend`) ─────────────────

/// One `(label, value)` row ahead of layout — what the `fields` mark and
/// [`legend_rows`] both feed into [`render_field_rows`].  The value arrives
/// styled: [`hang`] folds spans, so there is no second, flatter kind of value
/// that exists only in order to wrap.
struct FieldRow {
    label: String,
    value: Vec<Span<'static>>,
}

/// The slate-bold label lead: the label in the shared column, then the two
/// columns of air that separate it from the value.
fn field_label(label: &str, col: Col) -> Span<'static> {
    Span::styled(
        format!("{}  ", col.left(label)),
        Style::default().fg(SLATE).add_modifier(Modifier::BOLD),
    )
}

/// Aligned `(label, value)` rows in one shared `label_w` column — the primitive
/// [`render_fields`] and [`legend_rows`] both feed.  Every
/// value starts alike, and each value hangs under its label.
fn render_field_rows(rows: &[FieldRow], label: Col, width: usize) -> Vec<Line<'static>> {
    rows.iter()
        .flat_map(|r| hang(&[field_label(&r.label, label)], r.value.clone(), width))
        .collect()
}

/// Align pre-styled `(label, sample)` rows — the `/legend` panel.  Its samples
/// are the literal output of the rail / bar / grain builders, not data a
/// [`crate::card::Role`] could name, so they arrive styled: the one place the TUI shows
/// appearance, because appearance *is* the subject.
pub(super) fn legend_rows(rows: Vec<(&str, Vec<Span<'static>>)>, width: u16) -> Vec<Line<'static>> {
    let rows: Vec<FieldRow> = rows
        .into_iter()
        .map(|(label, spans)| FieldRow {
            label: label.to_string(),
            value: spans,
        })
        .collect();
    render_field_rows(&rows, label_col(&rows), width.into())
}

/// The label column of a row set that stands alone — a legend, a readout —
/// rather than sharing a card's [`Cols`].
fn label_col(rows: &[FieldRow]) -> Col {
    Col::of(rows.iter().map(|r| r.label.as_str()))
}
