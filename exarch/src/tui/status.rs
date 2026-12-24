//! The status rule under the transcript: two value-ramp bars — elapsed wait and
//! context fill — around the state label, with usage right-aligned, then the
//! scroll readout. `/legend` in `super::banner` draws the same marks as samples.

use super::line::usage_text;
use super::palette::{self, CYAN, Col, PURPLE, SLATE};
use super::rail;
use crate::provider::Usage;
use crate::record::AgentState;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// The agent's state, when it was entered, and the model text that has arrived
/// since — the status line's whole datum, so one transition resets all three.
/// The instant anchors the elapsed-wait bar to that transition rather than to
/// the last event of any kind, which is what makes a silent stream legible.
#[derive(Clone, Copy)]
pub(super) enum StateSpan {
    Active {
        state: AgentState,
        since: Instant,
        streamed: usize,
        /// Since when the agent's shell has been silent, if it is.
        silent: Option<Instant>,
    },
    Ended,
}

impl StateSpan {
    pub(super) fn new(state: AgentState) -> Self {
        Self::Active {
            state,
            since: Instant::now(),
            streamed: 0,
            silent: None,
        }
    }

    /// Re-entering the state already held keeps its clock.
    pub(super) fn enter(&mut self, next: AgentState) {
        if let Self::Active {
            state,
            since,
            streamed,
            silent: _,
        } = self
            && *state != next
        {
            (*state, *since, *streamed) = (next, Instant::now(), 0);
        }
    }

    pub(super) fn set_silent(&mut self, is_silent: bool) {
        if let Self::Active { silent, .. } = self {
            *silent = is_silent.then(Instant::now);
        }
    }

    /// Since when a call has waited for a silent shell.
    fn unheard(self) -> Option<Instant> {
        match self {
            Self::Active {
                state: AgentState::Evaluating,
                silent,
                ..
            } => silent,
            Self::Active { .. } | Self::Ended => None,
        }
    }

    pub(super) fn note_streamed(&mut self, chars: usize) {
        if let Self::Active { streamed, .. } = self {
            *streamed = streamed.saturating_add(chars);
        }
    }

    pub(super) fn pending(self) -> bool {
        matches!(self, Self::Active { state, .. } if state.pending())
    }

    fn timing(self) -> Option<Duration> {
        match self {
            Self::Active { state, since, .. } if state.pending() => {
                Some(self.unheard().unwrap_or(since).elapsed())
            }
            Self::Active { .. } | Self::Ended => None,
        }
    }
}

pub(super) fn rule_line(
    width: usize,
    state: StateSpan,
    scroll_pct: Option<u16>,
    usage: &Usage,
    last_input: u64,
    context_window: Option<u64>,
    status_model: &str,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();

    // The `Ns` digit ticks once a second, and the clock runs from the state's
    // own start: a streamed count that freezes under a wait reading minutes is
    // a stalled stream, which a per-event reset could never show.  `Ready` is
    // settled, so it reads as a clock at rest rather than a clock removed.
    let timing = state.timing();
    spans.extend(wait_bar(timing));
    // The clock and the streamed count are both magnitudes: without the rule's
    // own separator between them they read as one field, or worse as two
    // clocks.  It blanks with the clock, keeping its column either way.
    spans.push(Span::styled(
        if timing.is_some() {
            SEP.to_string()
        } else {
            Col::wide(UnicodeWidthStr::width(SEP)).left("")
        },
        Style::default().fg(SLATE),
    ));
    spans.push(state_label(state));
    // The state slot is padded to a fixed width, so this separator stands in one
    // column whatever the state — the eye finds the model name at the same place
    // every frame.
    spans.push(Span::styled(SEP, Style::default().fg(SLATE)));
    spans.push(Span::styled(
        status_model.to_owned(),
        Style::default().fg(SLATE),
    ));
    spans.push(Span::styled(SEP, Style::default().fg(SLATE)));

    // An unknown window keeps its column and reads `?`.
    if let Some(cap) = context_window
        && cap > 0
    {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "float division of counts, then rounded and min-clamped; cast saturates regardless"
        )]
        let pct = ((last_input as f64 / cap as f64) * 100.0).round() as u64;
        let pct = pct.min(999);
        spans.extend(ctx_ramp(pct));
        spans.push(Span::styled(format!(" {pct}%"), Style::default().fg(SLATE)));
    } else {
        spans.push(Span::styled(
            format!("ctx {}  ?", " ".repeat(CTX_BAR_W)),
            Style::default().fg(SLATE),
        ));
    }

    // Absent when the whole buffer fits, which is what `None` means here.
    if let Some(pct) = scroll_pct {
        spans.push(Span::styled(
            format!("{SEP}{}", scroll_text(pct)),
            Style::default().fg(SLATE),
        ));
    }

    let left_w: usize = spans.iter().map(Span::width).sum();
    // The usage block is right-aligned, so the space before it is elastic.  It
    // still takes the separator every other field takes, or a narrow terminal
    // that squeezes that space to nothing runs the scroll reading into the counts.
    let mut right = vec![Span::styled(SEP, Style::default().fg(SLATE))];
    right.extend(usage_text(usage));
    let rw: usize = right.iter().map(Span::width).sum();
    let gap = width.saturating_sub(left_w + rw);
    if gap > 0 {
        spans.push(Span::styled(" ".repeat(gap), Style::default().fg(SLATE)));
    }
    spans.extend(right);
    Line::from(spans)
}

/// The scroll readout: a magnitude in a fixed slot, standing in for a
/// right-margin scrollbar.  `/legend` draws the same text as its sample.
pub(super) fn scroll_text(pct: u16) -> String {
    if pct >= 100 {
        "⇣ end".to_owned()
    } else {
        format!("⇣ {pct}%")
    }
}

/// The state's name in slate — except [`AgentState::AwaitingModel`], which is
/// named by the text arrived in it instead: beside the elapsed bar, a count that
/// has stopped growing is the whole datum, and the state's own name says nothing
/// the bar does not.  That count wears the wait bar's [`PURPLE`], marking it as
/// the pair's other magnitude rather than a second clock.  Unpunctuated in every
/// state: the elapsed bar beside it already says whether anything is
/// outstanding, and an ellipsis would only say it again.
fn state_label(span: StateSpan) -> Span<'static> {
    let (label, ink) = match span {
        StateSpan::Active {
            state: AgentState::AwaitingModel,
            streamed,
            ..
        } => (streamed_count(streamed), PURPLE),
        StateSpan::Active { .. } if span.unheard().is_some() => ("shell silent".into(), SLATE),
        StateSpan::Active { state, .. } => (state.label().to_owned(), SLATE),
        StateSpan::Ended => ("ended".to_owned(), SLATE),
    };
    Span::styled(STATE_SLOT.left(&label), Style::default().fg(ink))
}

/// A character count in at most four columns, carrying its unit: `938 chars`,
/// `1.2k chars`, `47k chars`, `1.4M chars`.  Coarse on purpose — the datum is
/// whether it is still moving, not its value — and named, because an unlabelled
/// number beside an elapsed clock reads as one too.
fn streamed_count(chars: usize) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a streamed-character count never approaches f64's exact range"
    )]
    let n = chars as f64;
    let magnitude = match chars {
        0..=999 => chars.to_string(),
        1_000..=9_999 => format!("{:.1}k", n / 1_000.0),
        10_000..=999_999 => format!("{:.0}k", n / 1_000.0),
        _ => format!("{:.1}M", n / 1_000_000.0),
    };
    format!("{magnitude} chars")
}

/// Width of the ctx% value-ramp bar, in cells.
pub(super) const CTX_BAR_W: usize = 10;

/// The body both bars share: `filled` lit cells in `fill_col`, the rest dim slate.
fn bar_cells(filled: usize, bar_w: usize, fill_col: Color) -> Vec<Span<'static>> {
    let mut spans = Vec::with_capacity(bar_w);
    for _ in 0..filled {
        spans.push(Span::styled("█", Style::default().fg(fill_col)));
    }
    for _ in filled..bar_w {
        spans.push(Span::styled("░", Style::default().fg(SLATE)));
    }
    spans
}

/// The ctx% bar: [`CTX_BAR_W`] cells filled and lightened by `pct`, so near-full
/// glows. Lightness runs through [`rail::value_step`], so the bar and the
/// marginal rail share one value scale.
pub(super) fn ctx_ramp(pct: u64) -> Vec<Span<'static>> {
    let pct = pct.min(100) as usize;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "pct already clamped to 0..=100, result additionally clamped to CTX_BAR_W"
    )]
    let filled = ((pct as f64 / 100.0) * CTX_BAR_W as f64).round() as usize;
    let filled = filled.min(CTX_BAR_W);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "pct already clamped to 0..=100"
    )]
    let pct_u32 = pct as u32;
    let fill_col = palette::lighten(CYAN, rail::value_step(Some(pct_u32)));
    let mut spans = vec![Span::styled("ctx ", Style::default().fg(SLATE))];
    spans.extend(bar_cells(filled, CTX_BAR_W, fill_col));
    spans.push(Span::styled(" ", Style::default().fg(SLATE)));
    spans
}

/// The rule's own separator: every field of the status line is parted from the
/// next by this and nothing else.
const SEP: &str = " · ";

/// Width of the elapsed-wait bar, in cells.
pub(super) const WAIT_BAR_W: usize = 10;
/// The readout that follows the bar: [`clock_text`]'s figures and unit letter,
/// and a column of air off the track.  The clock sits flush right in it, so it
/// is the same field whether or not a clock is running in it.
const WAIT_READOUT: Col = Col::wide(CLOCK_FIGURES.cells() + 2);
/// The state-label slot, wide enough for the longest label (`waiting on
/// agents`): a state change never shifts the fields after it, and the separator
/// that follows stands in one column always.
const STATE_SLOT: Col = Col::wide(17);
/// Elapsed seconds to a `0..=3` lightness step. Not [`rail::value_step`], whose
/// 4/20/80 thresholds are calibrated for line counts and would burn this bar
/// white on nearly every turn.
pub(super) fn wait_step(secs: u64) -> u8 {
    match secs {
        0..=9 => 0,
        10..=19 => 1,
        20..=29 => 2,
        _ => 3,
    }
}

/// The elapsed-wait bar: [`WAIT_BAR_W`] cells growing with the seconds spent in
/// the current state and lightening as the wait drags, then a ` Ns ` readout.
/// [`PURPLE`] rather than the ctx ramp's cyan, so the two bars stay apart.
///
/// `None` is nothing being timed: the empty track stands — it is the scale the
/// filled cells are read against, and a scale that disappears between turns
/// takes the row's left edge with it — and the readout blanks.
pub(super) fn wait_bar(elapsed: Option<Duration>) -> Vec<Span<'static>> {
    let Some(elapsed) = elapsed else {
        let mut spans = bar_cells(0, WAIT_BAR_W, SLATE);
        spans.push(Span::raw(WAIT_READOUT.left("")));
        return spans;
    };
    let secs = elapsed.as_secs();
    // log2 fill, scaled so a minute reaches the edge: 0s → 0 cells, 16s → ~7.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "log2 of a small positive count, then min-clamped"
    )]
    let filled = ((((secs + 1) as f64).log2() * 1.7).round() as usize).min(WAIT_BAR_W);
    let fill_col = palette::lighten(PURPLE, wait_step(secs));
    let mut spans = bar_cells(filled, WAIT_BAR_W, fill_col);
    spans.push(Span::styled(
        WAIT_READOUT.right(&clock_text(secs)),
        Style::default().fg(SLATE),
    ));
    spans
}

/// The elapsed reading, right-aligned in three columns so that no field after it
/// shifts as the wait grows: seconds up to `999s`, then whole minutes — the only
/// resolution that still fits, and past a quarter hour the only one that still
/// says anything.
fn clock_text(secs: u64) -> String {
    let (count, unit) = if secs < 1_000 {
        (secs, 's')
    } else {
        ((secs / 60).min(999), 'm')
    };
    format!("{}{unit}", CLOCK_FIGURES.right(&count.to_string()))
}

/// The clock's figures — three columns, so no field after it shifts as the wait
/// grows.
const CLOCK_FIGURES: Col = Col::wide(3);
