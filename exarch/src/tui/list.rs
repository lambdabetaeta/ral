//! A highlighted choice among the rows of an overlay's list.

use ratatui::crossterm::event::KeyCode;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct List {
    /// Never zero.
    len: usize,
    /// Below `len`.
    at: usize,
}

impl List {
    /// Over `len` rows with `at`, or the last, highlighted; `None` of no rows.
    pub(super) fn new(len: usize, at: usize) -> Option<Self> {
        let at = at.min(len.checked_sub(1)?);
        Some(Self { len, at })
    }

    pub(super) fn selected(&self) -> usize {
        self.at
    }

    /// Move the highlight by an arrow or paging key; whether it moved.
    pub(super) fn key(&mut self, code: KeyCode, page: usize) -> bool {
        let last = self.len - 1;
        let at = match code {
            KeyCode::Up => self.at.saturating_sub(1),
            KeyCode::Down => last.min(self.at + 1),
            KeyCode::PageUp => self.at.saturating_sub(page),
            KeyCode::PageDown => last.min(self.at.saturating_add(page)),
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
}
