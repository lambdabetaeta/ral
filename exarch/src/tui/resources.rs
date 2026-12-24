//! The `/resources` rows for the accumulators the frontend owns — scrollback
//! and views — drawn as a card of their own, since only this thread may read
//! them.

use super::DEMOTE_IDLE;
use crate::card::resources::{Policy, ProbeRow};

/// The probed agent's scrollback: its figures beside the one window that bounds
/// them all, in one struct so a figure cannot drift from its bound.
#[derive(Clone, Copy)]
pub(super) struct ScrollbackFigures {
    /// Blocks the view fold holds, chrome set aside among them included.
    pub blocks: u64,
    /// Rendered rows those blocks put on screen, as of the last paint.
    pub rows: u64,
    /// Those rows' summed text bytes.
    pub bytes: u64,
    /// `record::BLOCKS_WINDOW` — the view fold's block window, which is the
    /// only thing that bounds the three figures above: a block leaves the
    /// screen when it leaves the fold.
    pub window: u64,
}

/// The fleet's view counts: per-agent views the frontend holds, split
/// live/dead, plus the live-agent tab count.
#[derive(Clone, Copy)]
pub(super) struct ViewFigures {
    pub live: u64,
    /// Views whose agent has died — lingering, or already gone down to
    /// its log path once past `tui::LINGER`.
    pub dead: u64,
    pub agents: u64,
}

/// The rows for the accumulators the frontend owns.  Pure in its figures, so
/// the row shapes are checkable without a terminal.
pub(super) fn frontend_rows(scrollback: ScrollbackFigures, views: ViewFigures) -> Vec<ProbeRow> {
    vec![
        ProbeRow::new(
            "scrollback.blocks",
            scrollback.blocks,
            None,
            Policy::Fold,
            Some(format!(
                "the view fold's blocks; bounded by its {}-block window",
                scrollback.window
            )),
        ),
        ProbeRow::new(
            "scrollback.rows",
            scrollback.rows,
            None,
            Policy::Fold,
            Some("what those blocks render to at the readable width".to_string()),
        ),
        ProbeRow::new(
            "scrollback.bytes",
            scrollback.bytes,
            None,
            Policy::Fold,
            Some(
                "no byte cap of its own; bounded indirectly by the fold's block window".to_string(),
            ),
        ),
        ProbeRow::new(
            "views.live",
            views.live,
            None,
            Policy::Unbounded,
            Some("one per live agent".to_string()),
        ),
        ProbeRow::new(
            "views.dead",
            views.dead,
            None,
            Policy::Fold,
            Some("gone down to its log path once past LINGER".to_string()),
        ),
        ProbeRow::new(
            "fleet.agents",
            views.agents,
            None,
            Policy::Reap,
            Some("the frontend's tab view; the spawn tree is the authority".to_string()),
        ),
        ProbeRow::new(
            "agents.demote",
            DEMOTE_IDLE.as_secs(),
            None,
            Policy::Warn,
            Some("a parked child demotes to a compact matrix row at this idle age".to_string()),
        ),
    ]
}
