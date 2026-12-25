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

pub(super) struct List<T> {
    /// Never empty.
    rows: Vec<T>,
    /// Below their number.
    at: usize,
    /// How many of them there is room for.
    page: usize,
}

impl<T> List<T> {
    /// Over `rows` with `at`, or the last, highlighted; `None` of no rows.
    pub(super) fn new(rows: Vec<T>, at: usize, page: usize) -> Option<Self> {
        let at = at.min(rows.len().checked_sub(1)?);
        Some(Self { rows, at, page })
    }

    pub(super) fn rows(&self) -> &[T] {
        &self.rows
    }

    pub(super) fn selected(&self) -> &T {
        &self.rows[self.at]
    }

    /// Move the highlight by an arrow or paging key; whether it moved.
    pub(super) fn key(&mut self, code: KeyCode) -> bool {
        let last = self.rows.len() - 1;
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
        let len = self.rows.len();
        let start = (self.at.saturating_sub(window / 2)).min(len.saturating_sub(window));
        start..len.min(start.saturating_add(window))
    }

    /// Draw the overlay `title`, where Enter does what `enter` says: `row` makes one of a width.
    pub(super) fn draw(
        &self,
        f: &mut Frame,
        (frame, anchor): (Rect, Anchor),
        (title, enter): (&str, &str),
        row: impl Fn(&T, usize) -> Line<'static>,
        note: &str,
    ) {
        let rows = u16::try_from(self.rows.len().min(self.page)).unwrap_or(u16::MAX);
        let heights = [rows, 1, 2];
        let body = overlay::draw(
            f,
            frame,
            anchor,
            (BODY_W, usize::from(heights.iter().sum::<u16>())),
            &format!(" {title} {}/{} ", self.at + 1, self.rows.len()),
            &format!(" ↑↓ choose · pgup/pgdn page · home/end · enter {enter} · esc keep "),
        );
        let [list, _, beneath] = Layout::vertical(heights.map(Constraint::Length)).areas(body);
        let lines: Vec<_> = (self.visible(usize::from(list.height)))
            .map(|i| {
                let row = row(&self.rows[i], usize::from(list.width));
                if i == self.at {
                    row.patch_style(Modifier::REVERSED)
                } else {
                    row
                }
            })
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
