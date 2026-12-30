//! The `/rewind` overlay: the prompts on screen, one of which is where the
//! conversation goes back to.  While it is up the transcript behind it
//! previews the cut — every row from the highlighted prompt on is ghosted
//! (`render::draw`, from the row `Scrollback::render_cut_window` returns) and
//! scrolled into view — so what Enter undoes is seen before it is done.
//! Display and input only; [`input`] drives it and posts the [`AgentCommand`].

use super::app::{App, Input, Overlay};
use super::list::List;
use super::overlay::Anchor;
use super::palette::{CYAN, Col, SLATE};
use super::text::truncate_spans;
use crate::record::AgentId;
use crate::window::AgentCommand;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

const VISIBLE_ROWS: usize = 5;

pub(super) struct RewindOverlay {
    /// Turn-opening prompts on screen, oldest first.
    list: List<(u64, String)>,
    /// The tab being rewound.
    pub(super) tab: AgentId,
}

impl RewindOverlay {
    /// Over `prompts`, the latest highlighted; `None` with nothing to rewind.
    pub(super) fn new(prompts: Vec<(u64, String)>, tab: AgentId) -> Option<Self> {
        Some(Self {
            list: List::new(prompts, usize::MAX, VISIBLE_ROWS)?,
            tab,
        })
    }

    /// The turn the highlighted prompt opened — the anchor Enter would post.
    pub(super) fn anchor(&self) -> u64 {
        self.list.selected().0
    }

    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let turns: Vec<_> = (self.list.rows().iter())
            .map(|(turn, _)| turn.to_string())
            .collect();
        let figures = Col::of(turns.iter().map(String::as_str));
        let row = |(turn, prompt): &(u64, String), width| {
            let words = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            let spans = [
                Span::styled(
                    format!("turn {}  ", figures.right(&turn.to_string())),
                    Style::default().fg(CYAN),
                ),
                Span::styled(words, Style::default().fg(SLATE)),
            ];
            Line::from(truncate_spans(&spans, width))
        };
        let note = format!(
            "⚠ This will remove the conversation from turn {} onwards from the context.\nThe state of the shell or the code will not be changed.",
            self.anchor()
        );
        let whose = ("REWIND", "rewind");
        self.list
            .draw(f, (frame, Anchor::Corner), whose, row, &note);
    }
}

/// `/rewind`: choose a prompt on the focused tab's transcript and post the
/// rewind to before it.
pub(super) fn rewind(app: &mut App) {
    let focused = app.tabs.focused();
    let Some(sb) = app.tabs.scrollback(focused) else {
        return;
    };
    let Some(overlay) = RewindOverlay::new(sb.prompts(), focused) else {
        app.push_error(focused, "nothing to rewind: no prompt is on screen yet");
        return;
    };
    app.open(Overlay::Rewind(overlay));
}

/// Move the highlight; Enter posts the rewind and Esc keeps, both closing.
pub(super) fn input(r: &mut RewindOverlay, input: &Input, app: &mut App) -> bool {
    match input {
        Input::Cancel => false,
        Input::Key(KeyCode::Enter) => {
            app.window.command(r.tab, AgentCommand::Rewind(r.anchor()));
            false
        }
        Input::Key(code) => {
            r.list.key(*code);
            true
        }
        Input::Save | Input::Paste(_) => true,
    }
}
