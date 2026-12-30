//! The `/resume` overlay: the earlier exarchates of this folder, one of which
//! Enter asks for and `d` dissolves.  It stays up, to say why one could not be
//! taken, or how it ended.

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::list::List;
use super::overlay::Anchor;
use super::palette::{CYAN, SLATE};
use super::text::{span_run_width, truncate_spans};
use crate::runs::RunSummary;
use crate::window::{self, start::named};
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
    list: List<RunSummary>,
    /// Result of the last action.
    pub(super) note: String,
}

impl RunsOverlay {
    /// Over `entries`, the one named `at` highlighted, or else the first; `None` of none.
    pub(super) fn new(entries: Vec<RunSummary>, at: &str) -> Option<Self> {
        let at = entries.iter().position(|entry| entry.name == at);
        Some(Self {
            list: List::new(entries, at.unwrap_or(0), VISIBLE_ROWS)?,
            note: String::new(),
        })
    }

    /// Move the highlight, or ask something of the highlighted one.
    fn key(&mut self, code: KeyCode) -> Option<Handoff> {
        let RunSummary { name, lives, .. } = self.list.selected();
        match code {
            KeyCode::Enter => return Some(Handoff::Take(name.clone())),
            KeyCode::Char('d') if *lives => return Some(Handoff::Dissolve(name.clone())),
            _ => {}
        }
        if self.list.key(code) {
            self.note.clear();
        }
        None
    }

    /// The ages that the rows show.
    pub(super) fn ages(&self) -> Vec<String> {
        self.list.rows().iter().map(age).collect()
    }

    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let enter = if self.list.selected().lives {
            "open · d dissolve"
        } else {
            "open"
        };
        self.list.draw(
            f,
            (frame, Anchor::Centre),
            ("RESUME", enter),
            row,
            &self.note,
        );
    }
}

/// How long ago `entry` was used, or that it is open.
fn age(entry: &RunSummary) -> String {
    if entry.lives {
        "open".to_owned()
    } else {
        crate::clock::hms(entry.used.elapsed().unwrap_or_default().as_secs())
    }
}

/// Age and first words, then at the right why it cannot be resumed.
fn row(entry: &RunSummary, width: usize) -> Line<'static> {
    let (cyan, slate) = (Style::default().fg(CYAN), Style::default().fg(SLATE));
    let when = age(entry);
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

/// `/resume`: open the menu on what this window can list; anew, where it is up, on the same one.
pub(super) fn resume(app: &mut App, ctx: &CommandCtx<'_>) {
    let focused = app.tabs.focused();
    let at = match app.overlay.take() {
        Some(Overlay::Runs(menu)) => menu.list.selected().name.clone(),
        _ => String::new(),
    };
    let here = named(&app.window.run_info().run);
    let listed = ctx.launcher.map_or_else(
        || Err("an attached window takes up no other: /detach, then `exarch` and /resume".into()),
        |launcher| launcher.others(&here),
    );
    match listed.map(|entries| RunsOverlay::new(entries, &at)) {
        Err(why) => app.push_error(focused, &why),
        Ok(None) => app.push_note(focused, "no earlier exarchate of this folder"),
        Ok(Some(overlay)) => app.open(Overlay::Runs(overlay)),
    }
}

/// Say `what` in the menu, or in the transcript where that is not up.
pub(super) fn say(app: &mut App, what: &str) {
    if let Some(Overlay::Runs(menu)) = &mut app.overlay {
        menu.note = crate::failure::one_line(what);
    } else {
        app.push_note(app.tabs.focused(), what);
    }
}

/// End the exarchate `name`, which may take a while, then list anew and say what came of it.
pub(super) fn dissolve(app: &mut App, name: String) {
    say(app, "telling it to end…");
    let end = move || {
        window::dissolve(crate::app::EXARCH, &name)
            .map(|(wrong, said)| format!("{name}: {wrong}{said}"))
    };
    app.work(end, |app, ctx, said| {
        if matches!(app.overlay, Some(Overlay::Runs(_))) {
            resume(app, ctx);
        }
        say(app, &said.flatten().unwrap_or_else(|why| why));
    });
}

/// Esc closes; anything else keeps the menu, and may hand over what was asked.
pub(super) fn input(r: &mut RunsOverlay, input: &Input) -> ControlFlow<(), Option<Handoff>> {
    match input {
        Input::Cancel => ControlFlow::Break(()),
        Input::Key(code) => ControlFlow::Continue(r.key(*code)),
        Input::Save | Input::Paste(_) => ControlFlow::Continue(None),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;
