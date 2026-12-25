//! The `/resume` overlay: the earlier exarchates of this folder, one of which
//! Enter asks for.  It stays up, to say why one could not be taken.

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::list::List;
use super::overlay::{self, Anchor};
use super::palette::{CYAN, SLATE};
use super::rewind::BODY_W;
use super::text::{span_run_width, truncate_spans};
use crate::runs::Entry;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use std::ops::ControlFlow;

const VISIBLE_ROWS: usize = 12;
/// Columns of the age, with the gap after it.
const WHEN_W: usize = 11;

pub(super) struct RunsOverlay {
    entries: Vec<Entry>,
    list: List,
    /// Why the last one asked for was not taken.
    refusal: Option<String>,
}

impl RunsOverlay {
    /// Over `entries`, the first highlighted; `None` of none.
    fn new(entries: Vec<Entry>) -> Option<Self> {
        let list = List::new(entries.len(), 0)?;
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
        if self.list.key(code, VISIBLE_ROWS) {
            self.refusal = None;
        }
        None
    }

    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let rows = self.entries.len().min(VISIBLE_ROWS);
        let list_h = u16::try_from(rows).unwrap_or(u16::MAX);
        let heights = [list_h, 1, 2];
        let body = overlay::draw(
            f,
            frame,
            Anchor::Centre,
            (BODY_W, usize::from(heights.iter().sum::<u16>())),
            &format!(
                " RESUME {}/{} ",
                self.list.selected() + 1,
                self.entries.len()
            ),
            " ↑↓ choose · pgup/pgdn page · home/end · enter open · esc keep ",
        );
        let [list, _, note] = Layout::vertical(heights.map(Constraint::Length)).areas(body);
        let width = usize::from(list.width);
        let lines: Vec<_> = self
            .list
            .visible(usize::from(list.height))
            .map(|i| row(&self.entries[i], i == self.list.selected(), width))
            .collect();
        f.render_widget(Paragraph::new(lines), list);
        if let Some(why) = &self.refusal {
            f.render_widget(
                Paragraph::new(crate::failure::one_line(why))
                    .wrap(Wrap { trim: true })
                    .style(Style::default().fg(SLATE)),
                note,
            );
        }
    }
}

/// Mark, age and first words, then at the right what else there is to know.
fn row(entry: &Entry, chosen: bool, width: usize) -> Line<'static> {
    let lit = |style: Style| {
        if chosen {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        }
    };
    let slate = lit(Style::default().fg(SLATE));
    let when = if entry.lives {
        "open".to_owned()
    } else {
        crate::clock::hms(entry.used.elapsed().unwrap_or_default().as_secs())
    };
    let words = entry
        .words
        .as_deref()
        .map(crate::failure::one_line)
        .filter(|words| !words.is_empty())
        .unwrap_or_else(|| "nothing said yet".to_owned());
    let agents = (entry.agents > 1).then(|| format!("{} agents", entry.agents));
    let unfit = (entry.unfit.as_deref())
        .filter(|_| !entry.lives)
        .map(crate::failure::one_line);
    let notes = [agents, unfit].into_iter().flatten().collect::<Vec<_>>();
    let right = truncate_spans(&[Span::styled(notes.join("  "), slate)], width / 2);

    let mark = Span::styled(if chosen { "▌ " } else { "  " }, Style::default().fg(CYAN));
    let when = Span::styled(format!("{when:<WHEN_W$}"), lit(Style::default().fg(CYAN)));
    let right_w = span_run_width(&right);
    let gap = if right_w == 0 { 0 } else { 2 };
    let lead = mark.width() + when.width();
    let room = width.saturating_sub(lead + gap + right_w);
    let words = truncate_spans(&[Span::styled(words, slate)], room);
    let pad = width.saturating_sub(lead + span_run_width(&words) + right_w);

    let mut spans = vec![mark, when];
    spans.extend(words);
    if right_w > 0 {
        spans.push(Span::styled(" ".repeat(pad), slate));
        spans.extend(right);
    }
    Line::from(truncate_spans(&spans, width))
}

/// `/resume`: open the menu on what this window can list.
pub(super) fn resume(app: &mut App, ctx: &CommandCtx<'_>) {
    let focused = app.tabs.focused();
    match (ctx.runs)() {
        Err(why) => app.push_error(focused, &why),
        Ok(entries) => match RunsOverlay::new(entries) {
            Some(overlay) => app.open(Overlay::Runs(overlay)),
            None => app.push_note(focused, "no earlier exarchate of this folder"),
        },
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
