//! Mouse gestures over the focused scrollback, as a transition system: reads of
//! the scrollback come in as `&Scrollback`, writes go out as an [`Effect`] for
//! `App` to apply.  Nothing here touches a scrollback mutably or the terminal.

use std::time::{Duration, Instant};

use clipboard::Copied;
use ratatui::crossterm::event::MouseEvent;
use ratatui::layout::{Position, Rect};

use crate::record::AgentId;

use super::scrollback::{Hit, Place, Scrollback};
use super::select::Cell;

pub(super) const COPY_TOAST_TTL: Duration = Duration::from_secs(2);

/// Where the content area sat in the last drawn frame; the only place mouse
/// coordinates become buffer cells.
pub(super) struct FrameGeom {
    pub(super) text: Rect,
    /// Where each row drawn stands.
    pub(super) places: Vec<Place>,
    /// The tab this frame drew.
    pub(super) tab: AgentId,
}

impl FrameGeom {
    /// The cell under the pointer, or `None` outside the content area.
    fn cell(&self, me: MouseEvent) -> Option<Cell> {
        self.text
            .contains(Position::new(me.column, me.row))
            .then(|| self.clamped_cell(me))
            .flatten()
    }

    /// The nearest drawn cell to the pointer: below the last row, its end.
    fn clamped_cell(&self, me: MouseEvent) -> Option<Cell> {
        let rel = usize::from(
            me.row
                .saturating_sub(self.text.y)
                .min(self.text.height.saturating_sub(1)),
        );
        let col = me.column.saturating_sub(self.text.x);
        match self.places.get(rel) {
            Some(&at) => Some(Cell { at, col }),
            None => self.places.last().map(|&at| Cell { at, col: u16::MAX }),
        }
    }

    /// One page: the content height less a row of overlap.
    fn page(&self) -> usize {
        usize::from(self.text.height.saturating_sub(1).max(1))
    }
}

/// A scrollback mutation the gesture asks for.
pub(super) enum Effect {
    /// Scroll by this many rows, negative for up.
    Scroll(isize),
    /// Cycle one part of one block a rung on.
    CycleBlock(Hit),
    /// Hand this text to the host clipboard; report back via
    /// [`GestureState::note_copy`].  `finished` where none of it is of an
    /// answer still streaming.
    Copy { text: String, finished: bool },
}

/// The left-button gesture.  `Selected` outlives the release so the
/// selection stays painted until the next press or a clear.
#[derive(Clone, Copy)]
enum Phase {
    Idle,
    /// Pressed but not yet moved; `block` is what a bare click will cycle.
    Pressed {
        anchor: Cell,
        block: Option<Hit>,
    },
    Dragging {
        anchor: Cell,
        head: Cell,
    },
    Selected {
        anchor: Cell,
        head: Cell,
    },
}

/// The corner readout for a copy's outcome: every copy reports here, whether
/// the gesture was a drag or `/copy`, and none of them lands in the scrollback.
pub(super) enum Toast {
    /// A drag-selection, counted in characters.
    Copied(usize),
    /// `/copy`, counted in lines of the reply.
    Reply(usize),
    /// A copy past what OSC 52 carries: only its last bytes went.
    Tail(usize),
    CopyFailed,
}

pub(super) struct GestureState {
    /// Geometry of the last drawn frame, so an event arriving between frames
    /// still maps to a buffer cell.
    frame: Option<FrameGeom>,
    phase: Phase,
    toast: Option<(Toast, Instant)>,
    /// Dialable part under the pointer; `render` lights its rail glyph.
    hover: Option<Hit>,
}

impl GestureState {
    pub(super) fn new() -> Self {
        Self {
            frame: None,
            phase: Phase::Idle,
            toast: None,
            hover: None,
        }
    }

    pub(super) fn record_frame(&mut self, frame: FrameGeom) {
        if self.frame.as_ref().is_some_and(|f| f.tab != frame.tab) {
            self.clear();
        }
        self.frame = Some(frame);
    }

    /// Whether the last drawn frame was `tab`'s.
    pub(super) fn drawn_for(&self, tab: AgentId) -> bool {
        self.frame.as_ref().is_some_and(|f| f.tab == tab)
    }

    /// The dialable part under the pointer.  Its whole vertical extent claims
    /// the pointer, not just the rail glyph, but each row reaches only as far
    /// right as its own text — the margin beside a short line is dead.
    fn hover_block(&self, me: MouseEvent, sb: &Scrollback) -> Option<Hit> {
        let cell = self.frame.as_ref()?.cell(me)?;
        let hit = sb.block_at(cell.at)?;
        (sb.block_dialable(hit) && usize::from(cell.col) < sb.row_width(cell.at)?).then_some(hit)
    }

    pub(super) fn hover(&self) -> Option<Hit> {
        self.hover
    }

    /// Recompute the hover target.  `App::mouse` calls this before dispatch, so
    /// `press` reads the event in hand.
    pub(super) fn update_hover(&mut self, me: MouseEvent, sb: Option<&Scrollback>) {
        self.hover = sb.and_then(|sb| self.hover_block(me, sb));
    }

    /// Begin a left-button gesture: drop any prior selection and anchor at the
    /// pressed cell.  Outside the content area the click only clears.
    pub(super) fn press(&mut self, me: MouseEvent) {
        self.phase = match self.frame.as_ref().and_then(|f| f.cell(me)) {
            Some(anchor) => Phase::Pressed {
                anchor,
                block: self.hover,
            },
            None => Phase::Idle,
        };
    }

    /// Extend the selection to the pointer, clamped to the visible window; past
    /// either edge the scrollback scrolls one `step` as well, so a drag held
    /// there keeps reaching further content rather than stalling at the
    /// frame's rim.
    pub(super) fn drag(&mut self, me: MouseEvent, step: isize) -> Option<Effect> {
        let frame = self.frame.as_ref()?;
        let anchor = match self.phase {
            Phase::Pressed { anchor, .. } | Phase::Dragging { anchor, .. } => anchor,
            Phase::Idle | Phase::Selected { .. } => return None,
        };
        let head = frame.clamped_cell(me)?;
        self.phase = Phase::Dragging { anchor, head };
        // The screen may have no row above the first, so that one scrolls too.
        if me.row <= frame.text.y && head.at < anchor.at {
            Some(Effect::Scroll(-step))
        } else if me.row >= frame.text.bottom() {
            Some(Effect::Scroll(step))
        } else {
            None
        }
    }

    /// Finish a left-button gesture: a drag copies its selection, a bare click
    /// cycles its block.
    pub(super) fn release(&mut self, sb: Option<&Scrollback>) -> Option<Effect> {
        match self.phase {
            Phase::Dragging { anchor, head } => {
                self.phase = Phase::Selected { anchor, head };
                let (lo, hi) = (anchor.min(head), anchor.max(head));
                sb.map(|sb| Effect::Copy {
                    finished: sb.finished(hi.at),
                    text: sb.selection_text(lo, hi),
                })
            }
            Phase::Pressed { block, .. } => {
                self.phase = Phase::Idle;
                block.map(Effect::CycleBlock)
            }
            Phase::Idle | Phase::Selected { .. } => None,
        }
    }

    /// Scroll by one page in `dir`, or ten rows before the first frame has
    /// fixed a geometry.
    pub(super) fn scroll_page(&self, dir: isize) -> Effect {
        let page = self.frame.as_ref().map_or(10, FrameGeom::page);
        #[allow(
            clippy::cast_possible_wrap,
            reason = "a page is at most a terminal height (u16)"
        )]
        Effect::Scroll(dir * page as isize)
    }

    pub(super) fn clear(&mut self) {
        self.phase = Phase::Idle;
        self.hover = None;
    }

    /// The live selection as `(lo, hi)` in buffer order.
    pub(super) fn selection(&self) -> Option<(Cell, Cell)> {
        match self.phase {
            Phase::Dragging { anchor, head } | Phase::Selected { anchor, head } => {
                Some((anchor.min(head), anchor.max(head)))
            }
            Phase::Idle | Phase::Pressed { .. } => None,
        }
    }

    /// Record a copy's outcome, `whole` when all of it landed.
    pub(super) fn note_copy(&mut self, sent: Option<Copied>, whole: Toast) {
        self.note(match sent {
            None => Toast::CopyFailed,
            Some(Copied::Tail(n)) => Toast::Tail(n),
            Some(Copied::Whole) => whole,
        });
    }

    fn note(&mut self, toast: Toast) {
        self.toast = Some((toast, Instant::now()));
    }

    /// The toast, while it is still to be shown.
    pub(super) fn toast(&self) -> Option<&Toast> {
        self.toast
            .as_ref()
            .filter(|(_, born)| born.elapsed() < COPY_TOAST_TTL)
            .map(|(t, _)| t)
    }

    /// Whether the toast is live, plus `margin` — which must span a frame
    /// interval, since only a redraw past the expiry can erase it.
    pub(super) fn toast_live(&self, margin: Duration) -> bool {
        self.toast
            .as_ref()
            .is_some_and(|(_, born)| born.elapsed() < COPY_TOAST_TTL + margin)
    }
}
