//! The dialog that answers an agent's proposed change of a config file.

use super::app::{App, Input, Overlay};
use super::dial::Detail;
use super::diff::diff_body;
use super::overlay::{self, Anchor};
use super::text::{hang, span_run_width, wrap_line};
use crate::card::Diff;
use crate::record::{AgentId, Proposal};
use crate::window::Window;
use ral_core::path::shown_at_home;
use ral_core::syntax::printable;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

const BODY_W: u16 = 96;

/// Who asks for what.
pub(super) fn asks(Proposal { model, of, .. }: &Proposal) -> String {
    format!("{} wants to change {of}", printable(model))
}

pub(super) struct ProposalOverlay {
    tab: AgentId,
    /// The log line of the proposal shown, which an answer names.
    line: u64,
    title: String,
    /// The file as shown.
    file: String,
    diff: Diff,
    /// The first body row drawn, and how many were.
    at: usize,
    page: usize,
    /// The last body row has been drawn.
    seen: bool,
}

impl ProposalOverlay {
    fn new(window: &Window, tab: AgentId) -> Option<Self> {
        let (line, proposal) = window.proposal(tab)?;
        Some(Self {
            tab,
            line,
            title: asks(proposal),
            file: if window.elsewhere() {
                proposal.file.clone()
            } else {
                shown_at_home(&proposal.file)
            },
            diff: Diff::between(&proposal.was, &proposal.text),
            at: 0,
            page: 0,
            seen: false,
        })
    }

    /// The proposal shown, unless it was answered, replaced or dropped.
    fn standing<'a>(&self, window: &'a Window) -> Option<&'a Proposal> {
        let (line, proposal) = window.proposal(self.tab)?;
        (line == self.line).then_some(proposal)
    }

    fn body(&self, proposal: Option<&Proposal>, width: usize) -> Vec<Line<'static>> {
        let Some(proposal) = proposal else {
            return vec![Line::raw("this proposal no longer stands")];
        };
        let mut lines = if self.diff.hunks.is_empty() {
            vec![Line::raw("the file has this text already")]
        } else {
            diff_body(&printable(&self.file), &self.diff, width, Detail::Full)
        };
        lines.extend([Line::default(), Line::raw("What this does:")]);
        for does in &proposal.does {
            let does = vec![Span::raw(printable(does))];
            lines.extend(hang(&[Span::raw("- ")], does, width));
        }
        lines.extend([
            Line::default(),
            Line::raw("Rationale, in the agent's words:"),
        ]);
        // Every row of it stands in, so that none passes for a line of exarch's.
        let why = vec![Span::raw(format!("\"{}\"", printable(&proposal.rationale)))];
        lines.extend(hang(&[Span::raw("  ")], why, width));
        lines.iter().flat_map(|l| wrap_line(l, width)).collect()
    }

    pub(super) fn render(&mut self, window: &Window, f: &mut Frame, frame: Rect) {
        let proposal = self.standing(window);
        let width = overlay::body_width(BODY_W, frame);
        let mut lines = self.body(proposal, usize::from(width));
        let height = lines.len().min(overlay::body_height(frame));
        let at = self.at.min(lines.len() - height);
        (self.at, self.page) = (at, height);
        let fits = |l: &Line| span_run_width(&l.spans) <= usize::from(width);
        let whole = height > 0 && lines.iter().all(fits) && self.diff.cut() == 0;
        self.seen |= whole && at + height == lines.len();
        let hints: &[&str] = if proposal.is_none() {
            &["esc close"]
        } else if self.seen {
            &["esc close", "y yes", "n no", "d discuss"]
        } else {
            &["esc close", "↓ more"]
        };
        let title = format!(" {} ", self.title);
        let size = (width, height);
        let body = overlay::draw(f, frame, Anchor::Centre, size, &title, hints);
        f.render_widget(Paragraph::new(lines.split_off(at)), body);
    }

    fn scroll(&mut self, code: KeyCode) {
        let (at, page) = (self.at, self.page);
        self.at = match code {
            KeyCode::Up => at.saturating_sub(1),
            KeyCode::Down => at.saturating_add(1),
            KeyCode::PageUp => at.saturating_sub(page),
            KeyCode::PageDown => at.saturating_add(page),
            KeyCode::Home => 0,
            KeyCode::End => usize::MAX,
            _ => at,
        };
    }
}

/// Open the focused tab's proposal, if it has one.
pub(super) fn open(app: &mut App) {
    if let Some(overlay) = ProposalOverlay::new(&app.window, app.tabs.focused()) {
        app.open(Overlay::Proposal(overlay));
    }
}

/// Scroll, or answer and close; closing without an answer leaves the proposal standing.
pub(super) fn input(p: &mut ProposalOverlay, input: &Input, app: &mut App) -> bool {
    let code = match input {
        Input::Cancel => return false,
        Input::Key(code) => *code,
        Input::Save | Input::Paste(_) => return true,
    };
    let stands = p.standing(&app.window).is_some();
    let yes = match code {
        KeyCode::Char('d') => return false,
        KeyCode::Char('y') if p.seen && stands => true,
        KeyCode::Char('n') if stands => false,
        code => {
            p.scroll(code);
            return true;
        }
    };
    app.window.answer(p.tab, p.line, yes);
    false
}

#[cfg(test)]
pub(super) mod tests;
