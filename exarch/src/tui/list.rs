//! The overlays that are a list: a highlighted choice among rows, and a note beneath them.

use super::overlay::{self, Anchor};
use super::palette::SLATE;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use std::ops::Range;

const BODY_W: u16 = 96;

#[derive(Clone, Copy)]
pub(super) struct List {
    /// Never zero.
    len: usize,
    /// Below `len`.
    at: usize,
    /// How many rows there is room for.
    page: usize,
}

impl List {
    /// Over `len` rows with `at`, or the last, highlighted; `None` of no rows.
    pub(super) fn new(len: usize, at: usize, page: usize) -> Option<Self> {
        let at = at.min(len.checked_sub(1)?);
        Some(Self { len, at, page })
    }

    pub(super) fn selected(&self) -> usize {
        self.at
    }

    /// Move the highlight by an arrow or paging key; whether it moved.
    pub(super) fn key(&mut self, code: KeyCode) -> bool {
        let last = self.len - 1;
        let at = match code {
            KeyCode::Up => self.at.saturating_sub(1),
            KeyCode::Down => last.min(self.at + 1),
            KeyCode::PageUp => self.at.saturating_sub(self.page),
            KeyCode::PageDown => last.min(self.at.saturating_add(self.page)),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => self.at,
        };
        std::mem::replace(&mut self.at, at) != at
    }

    /// The rows that a `window` of them shows, the highlight among them.
    pub(super) fn visible(&self, window: usize) -> Range<usize> {
        let start = self
            .at
            .saturating_sub(window / 2)
            .min(self.len.saturating_sub(window));
        start..self.len.min(start.saturating_add(window))
    }

    /// `style`, lit if row `i` is the highlighted one.
    pub(super) fn lit(&self, i: usize, style: Style) -> Style {
        if i == self.at {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        }
    }

    /// Draw the overlay `title`, where Enter does what `enter` says: `row` makes one of a width.
    pub(super) fn draw(
        &self,
        f: &mut Frame,
        (frame, anchor): (Rect, Anchor),
        (title, enter): (&str, &str),
        row: impl Fn(usize, usize) -> Line<'static>,
        note: &str,
    ) {
        let rows = u16::try_from(self.len.min(self.page)).unwrap_or(u16::MAX);
        let heights = [rows, 1, 2];
        let body = overlay::draw(
            f,
            frame,
            anchor,
            (BODY_W, usize::from(heights.iter().sum::<u16>())),
            &format!(" {title} {}/{} ", self.at + 1, self.len),
            &format!(" ↑↓ choose · pgup/pgdn page · home/end · enter {enter} · esc keep "),
        );
        let [list, _, beneath] = Layout::vertical(heights.map(Constraint::Length)).areas(body);
        let lines: Vec<_> = (self.visible(usize::from(list.height)))
            .map(|i| row(i, usize::from(list.width)))
            .collect();
        f.render_widget(Paragraph::new(lines), list);
        f.render_widget(
            Paragraph::new(note)
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(SLATE)),
            beneath,
        );
    }
}
