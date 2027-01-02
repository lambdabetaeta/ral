//! The full-screen TUI frontend.
//!
//! [`enter`] takes the terminal — raw mode, alternate screen, bracketed paste,
//! mouse capture — and [`run`] is the loop that the user types into.
//!
//! The frontend is a [`crate::window`] on the exarchate: it takes the events on its
//! render cadence, and owns its scrollback rather than the host terminal's,
//! redrawing the whole screen at each draw.

mod app;
mod banner;
mod block;
mod board;
mod commands;
mod dial;
mod diff;
mod export;
mod gauge;
mod gesture;
mod group;
mod highlight;
mod line;
mod list;
mod login;
mod matrix;
mod md;
mod mirror;
mod model_picker;
mod overlay;
mod palette;
mod paste_burst;
mod picker;
mod prompt;
mod proposal;
mod providers;
mod rail;
mod render;
mod resume;
mod rewind;
mod row;
mod scrollback;
mod select;
mod status;
mod tabs;
mod terminal;
mod text;
mod tui_loop;

use std::time::Duration;

pub(super) use app::App;
pub(crate) use app::CommandCtx;
#[cfg(test)]
pub(crate) use commands::listed as commands;
pub(crate) use export::export_exarchate;
pub(crate) use terminal::TerminalGuard;
pub(crate) use tui_loop::{WindowExit, not_kept, run};

/// Take the terminal for the TUI — raw mode, the alternate screen, and fd 2
/// redirected to `stderr.log` in the cache — before the first thing it shows.
///
/// # Errors
/// If the terminal cannot be put into those modes, or the log not opened.
pub(crate) fn enter() -> Result<TerminalGuard, String> {
    let cache = crate::app::EXARCH.own(ral_core::path::XdgKind::Cache)?;
    TerminalGuard::enter(&cache).map_err(|e| format!("ratatui init: {e}"))
}

/// How long a dead subagent's tab survives in the bar, so its last frame is
/// still readable before `tabs` ages it out.
pub(super) const LINGER: Duration = Duration::from_secs(90);
/// How long a quiesced helper may sit idle before its row demotes to a
/// compact slate, in place in the spawn tree.
///
/// A frontend rule read off the time of the agent's last line: nothing agent-side
/// acts at the mark.
pub(crate) const DEMOTE_IDLE: Duration = Duration::from_mins(5);

/// The rows of `card` as the transcript draws it in a window `width` columns wide.
#[cfg(test)]
pub(crate) fn drawn(card: &crate::card::Card, width: u16) -> Vec<String> {
    let rows = line::render_card_framed(card, width);
    rows.iter().map(ToString::to_string).collect()
}
