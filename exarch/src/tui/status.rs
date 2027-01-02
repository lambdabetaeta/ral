//! The status rule under the transcript: two value-ramp bars — elapsed wait and
//! context fill — around the state label, then the scroll readout, with usage
//! right-aligned. `/legend` in `super::banner` draws the same marks as samples.

use super::line::usage_text;
use super::palette::{self, CYAN, Col, PURPLE, READ_W, SLATE};
use super::rail;
use super::text::{cells, elide_middle, span_run_width};
use crate::provider::Usage;
use crate::record::AgentState;
use crate::window::Vitals;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::time::Duration;

/// The agent's state, how long it has stood, and the model text that has
/// arrived since — the status line's whole datum, read off the exarchate's vitals at
/// each frame.  The wait is measured from the state's own start, which is what
/// makes a silent stream legible.
#[derive(Clone, Copy)]
pub(super) enum StateSpan {
    Active {
        state: AgentState,
        waited: Duration,
        streamed: usize,
        /// How long the agent's shell has been silent, if it is.
        silent: Option<Duration>,
    },
    Dismissed,
    Ended,
}

impl StateSpan {
    /// As `vitals` stand at the exarchate's time `now`; an agent with none yet is
    /// [`AgentState::Ready`].
    pub(super) fn of(vitals: Option<&Vitals>, now: u64) -> Self {
        let since = |then: u64| Duration::from_millis(now.saturating_sub(then));
        vitals.map_or(
            Self::Active {
                state: AgentState::Ready,
                waited: Duration::ZERO,
                streamed: 0,
                silent: None,
            },
            |vitals| Self::Active {
                state: vitals.state,
                waited: since(vitals.since),
                streamed: usize::try_from(vitals.streamed).unwrap_or(usize::MAX),
                silent: vitals.silent.map(since),
            },
        )
    }

    /// How long the shell has been silent, where a call waits for it or the agent has quiesced.
    fn unheard(self) -> Option<Duration> {
        match self {
            Self::Active {
                state: AgentState::Evaluating | AgentState::Ready,
                silent,
                ..
            } => silent,
            Self::Active { .. } | Self::Dismissed | Self::Ended => None,
        }
    }

    pub(super) fn pending(self) -> bool {
        matches!(self, Self::Active { state, .. } if state.pending())
    }

    fn timing(self) -> Option<Duration> {
        match self {
            Self::Active { state, waited, .. } if state.pending() => {
                Some(self.unheard().unwrap_or(waited))
            }
            Self::Active { .. } | Self::Dismissed | Self::Ended => None,
        }
    }
}

/// The line of a strip `room` columns wide, its usage flush right within [`READ_W`]. `model` comes
/// after its account. Where there is no room for all, there go, in this order: the account, the
/// tracks of the two bars, the token counts and the middle of the model's name.
pub(super) fn rule_line(
    room: usize,
    state: StateSpan,
    scroll_pct: Option<u16>,
    usage: &Usage,
    last_input: u64,
    context_window: Option<u64>,
    (account, model): (&str, &str),
) -> Line<'static> {
    let slate = |text: String| Span::styled(text, Style::default().fg(SLATE));
    let timing = state.timing();
    let context = context_window
        .filter(|&cap| cap > 0 && last_input > 0)
        .map(|cap| ((last_input.saturating_mul(100)).saturating_add(cap / 2) / cap).min(999));
    let lay = |tracks: bool, counts: bool, model: &str| {
        // The clock runs from the state's own start, so a streamed count that freezes under
        // a wait reading minutes is a stalled stream. `Ready` has a clock at rest.
        let mut left = wait_bar(timing);
        if !tracks {
            left.drain(..WAIT_BAR_W);
        }
        // Without it the clock and the streamed count beside it would read as one field.
        left.push(slate(Col::wide(cells(SEP)).left(if timing.is_some() {
            SEP
        } else {
            ""
        })));
        left.extend([state_label(state), slate(format!("{SEP}{model}{SEP}"))]);
        // An unknown window, or a request not counted yet, keeps its column and reads `?`.
        match (context, tracks) {
            (Some(pct), true) => left.extend(ctx_ramp(pct)),
            (None, true) => left.push(slate(format!("ctx {} ", " ".repeat(CTX_BAR_W)))),
            (_, false) => left.push(slate("ctx".to_owned())),
        }
        left.push(slate(
            context.map_or_else(|| " ?".to_owned(), |pct| format!(" {pct}%")),
        ));
        // Absent when the whole buffer fits, which is what `None` means here.
        left.extend(scroll_pct.map(|pct| slate(format!("{SEP}{}", scroll_text(pct)))));
        let mut right = usage_text(usage);
        if !counts {
            right.drain(..right.len() - 1);
        }
        right.insert(0, slate(SEP.to_owned()));
        (left, right)
    };
    let width = |(left, right): &(Vec<_>, Vec<_>)| span_run_width(left) + span_run_width(right);
    let full = format!("{account}{model}");
    let (mut line, right) = [(true, &*full), (true, model), (false, model)]
        .into_iter()
        .map(|(tracks, model)| lay(tracks, true, model))
        .find(|line| width(line) <= room)
        .unwrap_or_else(|| {
            let rest = width(&lay(false, false, ""));
            lay(
                false,
                false,
                &elide_middle(model, room.saturating_sub(rest)),
            )
        });
    let gap = room
        .min(READ_W.into())
        .saturating_sub(span_run_width(&line) + span_run_width(&right));
    line.push(slate(" ".repeat(gap)));
    line.extend(right);
    Line::from(line)
}

/// The scroll readout: a magnitude of four or five columns, standing in for a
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
        StateSpan::Dismissed => ("dismissed".to_owned(), SLATE),
        StateSpan::Ended => ("ended".to_owned(), SLATE),
    };
    Span::styled(STATE_SLOT.left(&label), Style::default().fg(ink))
}

/// A character count in at most five columns, carrying its unit: `938 chars`,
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
    let pct = u32::try_from(pct.min(100)).unwrap_or(100);
    let filled = (pct as usize * CTX_BAR_W + 50) / 100;
    let fill_col = palette::lighten(CYAN, rail::value_step(Some(pct)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_line_gives_up_what_is_worth_least() {
        let line = |room| {
            let model = ("anthropic/", "claude-opus-5-6 (high)");
            let usage = Usage::default();
            rule_line(room, StateSpan::Ended, None, &usage, 43, Some(100), model).to_string()
        };
        for (room, gone) in [
            (55, "opus-5-6 ("),
            (80, "░"),
            (100, "anthropic"),
            (130, "…"),
        ] {
            let shown = line(room);
            assert!(
                cells(&shown) <= room && !shown.contains(gone),
                "{room}: {shown}"
            );
            assert!(
                shown.contains("ended") && shown.contains("43%"),
                "{room}: {shown}"
            );
        }
    }
}
