//! The `/resume` overlay: the earlier exarchates of this folder, one of which
//! Enter asks for.  It stays up, to say why one could not be taken.

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::list::List;
use super::overlay::Anchor;
use super::palette::{CYAN, SLATE};
use super::text::{span_run_width, truncate_spans};
use crate::runs::Entry;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::ops::ControlFlow;

const VISIBLE_ROWS: usize = 12;
/// Columns of the age, with the gap after it.
const WHEN_W: usize = 11;
/// Columns kept free after the words.
const GAP: usize = 2;

pub(super) struct RunsOverlay {
    entries: Vec<Entry>,
    list: List,
    /// Why the last one asked for was not taken.
    refusal: Option<String>,
}

impl RunsOverlay {
    /// Over `entries`, the first highlighted; `None` of none.
    fn new(entries: Vec<Entry>) -> Option<Self> {
        let list = List::new(entries.len(), 0, VISIBLE_ROWS)?;
        Some(Self {
            entries,
            list,
            refusal: None,
        })
    }

    pub(super) fn refuse(&mut self, why: String) {
        self.refusal = Some(why);
    }

    /// Move the highlight, or on Enter name the highlighted one.
    fn key(&mut self, code: KeyCode) -> Option<String> {
        if code == KeyCode::Enter {
            return Some(self.entries[self.list.selected()].name.clone());
        }
        if self.list.key(code) {
            self.refusal = None;
        }
        None
    }

    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let row = |i: usize, width| row(&self.entries[i], |style| self.list.lit(i, style), width);
        let note = crate::failure::one_line(self.refusal.as_deref().unwrap_or_default());
        let whose = ("RESUME", "open");
        (self.list).draw(f, (frame, Anchor::Centre), whose, row, &note);
    }
}

/// Age and first words, then at the right why it cannot be resumed.
fn row(entry: &Entry, lit: impl Fn(Style) -> Style, width: usize) -> Line<'static> {
    let (cyan, slate) = (
        lit(Style::default().fg(CYAN)),
        lit(Style::default().fg(SLATE)),
    );
    let when = if entry.lives {
        "open".to_owned()
    } else {
        crate::clock::hms(entry.used.elapsed().unwrap_or_default().as_secs())
    };
    let words = match &entry.words {
        Some(words) => crate::failure::one_line(words),
        None if entry.lives => "nothing said yet".to_owned(),
        None => String::new(),
    };
    let unfit = (entry.unfit.clone()).filter(|_| !entry.lives);
    let room = width.saturating_sub(WHEN_W);
    let unfit = truncate_spans(&[Span::styled(unfit.unwrap_or_default(), slate)], room / 2);
    let room = room.saturating_sub(span_run_width(&unfit));
    let words = truncate_spans(&[Span::styled(words, slate)], room.saturating_sub(GAP));
    let gap = " ".repeat(room.saturating_sub(span_run_width(&words)));
    let mut spans = vec![Span::styled(format!("{when:<WHEN_W$}"), cyan)];
    spans.extend(words);
    spans.push(Span::styled(gap, slate));
    spans.extend(unfit);
    Line::from(spans)
}

/// `/resume`: open the menu on what this window can list.
pub(super) fn resume(app: &mut App, ctx: &CommandCtx<'_>) {
    let focused = app.tabs.focused();
    let listed = ctx.runs.map_or_else(
        || {
            Err(
                "this window has its exarchate: leave it (/quit ends it and keeps it in the list), \
                 then `exarch` and /resume"
                    .into(),
            )
        },
        |list| list(),
    );
    match listed.map(RunsOverlay::new) {
        Err(why) => app.push_error(focused, &why),
        Ok(None) => app.push_note(focused, "no earlier exarchate of this folder"),
        Ok(Some(overlay)) => app.open(Overlay::Runs(overlay)),
    }
}

/// Esc closes; anything else keeps the menu, Enter also handing over its choice.
pub(super) fn input(r: &mut RunsOverlay, input: &Input) -> ControlFlow<(), Option<Handoff>> {
    match input {
        Input::Cancel => ControlFlow::Break(()),
        Input::Key(code) => ControlFlow::Continue(r.key(*code).map(Handoff::Take)),
        Input::Save | Input::Paste(_) => ControlFlow::Continue(None),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
