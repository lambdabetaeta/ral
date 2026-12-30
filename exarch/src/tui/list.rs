//! The overlays that are a list: a highlighted choice among rows, and a note beneath them.

use super::overlay::{self, Anchor};
use super::palette::SLATE;
use super::text::wrap_line;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::cell::Cell;
use std::ops::Range;

const BODY_W: u16 = 96;

pub(super) struct List<T> {
    /// Never empty.
    rows: Vec<T>,
    /// Below their number.
    at: usize,
    /// The most of them shown at once.
    most: usize,
    /// How many were last drawn, which a page steps over.
    page: Cell<usize>,
}

impl<T> List<T> {
    /// Over `rows` with `at`, or the last, highlighted; `None` of no rows.
    pub(super) fn new(rows: Vec<T>, at: usize, most: usize) -> Option<Self> {
        let at = at.min(rows.len().checked_sub(1)?);
        let page = Cell::new(most);
        Some(Self {
            rows,
            at,
            most,
            page,
        })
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
            KeyCode::PageUp => self.at.saturating_sub(self.page.get()),
            KeyCode::PageDown => last.min(self.at.saturating_add(self.page.get())),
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
        let width = overlay::body_width(BODY_W, frame);
        // `wrap_line` turns a line break into a blank.
        let note: Vec<_> = (note.lines())
            .map(|line| Line::styled(line.to_owned(), Style::default().fg(SLATE)))
            .flat_map(|line| wrap_line(&line, usize::from(width)))
            .collect();
        // Two rows at the least, so that the menu does not jump.
        let under = 1 + note.len().max(2);
        let shown = overlay::scrolling(frame, self.rows.len().min(self.most), under);
        self.page.set(shown);
        let body = overlay::draw(
            f,
            frame,
            anchor,
            (width, shown + under),
            &format!(" {title} {}/{} ", self.at + 1, self.rows.len()),
            &[
                "esc keep",
                &format!("enter {enter}"),
                "↑↓ choose",
                "pgup/pgdn page",
                "home/end",
            ],
        );
        let mut lines: Vec<_> = (self.visible(shown))
            .map(|i| {
                let row = row(&self.rows[i], usize::from(body.width));
                if i == self.at {
                    row.patch_style(Modifier::REVERSED)
                } else {
                    row
                }
            })
            .collect();
        lines.push(Line::default());
        lines.extend(note);
        f.render_widget(Paragraph::new(lines), body);
    }
}
