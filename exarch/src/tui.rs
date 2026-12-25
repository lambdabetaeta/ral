//! The full-screen TUI frontend.
//!
//! [`enter`] takes the terminal — raw mode, alternate screen, bracketed paste,
//! mouse capture — [`before()`] holds it until the first message begins a run,
//! and [`run`] for the REPL loop the user types into.
//!
//! The frontend is a [`crate::window`] on the run: it takes the news on its
//! render cadence, and owns its scrollback rather than the host terminal's,
//! redrawing the whole screen each tick.

mod app;
mod banner;
mod before;
mod block;
mod commands;
mod dial;
mod diff;
mod export;
mod fidelity;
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
mod providers;
mod rail;
mod render;
mod resources;
mod rewind;
mod row;
mod runs;
mod scrollback;
mod select;
mod status;
mod tabs;
mod terminal;
mod text;
mod tui_loop;

use ral_core::own::OwnDir;
use std::time::Duration;

pub(super) use app::App;
pub(crate) use app::CommandCtx;
pub(crate) use before::{Before, Went, before};
pub(crate) use export::export_run;
use terminal::TerminalGuard;
#[cfg(unix)]
pub(crate) use terminal::{StderrRedirect, stderr_to};
#[cfg_attr(
    not(unix),
    allow(unused_imports, reason = "only Unix attaches a window")
)]
pub(crate) use tui_loop::Left;
pub(crate) use tui_loop::{report, run};

/// Take the terminal for the TUI — raw mode, the alternate screen, and fd 2
/// redirected to `stderr.log` in `dir` — before the first thing it shows.
///
/// # Errors
/// If the terminal cannot be put into those modes, or the log not opened.
pub(crate) fn enter(dir: &OwnDir) -> Result<Screen, String> {
    let guard = TerminalGuard::enter(dir).map_err(|e| format!("ratatui init: {e}"))?;
    let typed = String::new();
    Ok(Screen { guard, typed })
}

/// The terminal as one window hands it to the next.
pub(crate) struct Screen {
    guard: TerminalGuard,
    /// Typed, and not sent.
    typed: String,
}

impl Screen {
    /// Leave it, saying what was typed there.
    pub(crate) fn keep(self) {
        drop(self.guard);
        if !self.typed.trim().is_empty() {
            ral_core::errln!("Not sent: {}", self.typed);
        }
    }
}

/// How long a dead subagent's tab survives in the bar, so its last frame is
/// still readable before `tabs` ages it out.
pub(super) const LINGER: Duration = Duration::from_secs(90);
/// How long a resting helper may sit idle before its row demotes to a
/// compact slate, in place in the spawn tree.
///
/// A frontend rule read off the agent's own exchange clock: nothing agent-side
/// acts at the mark.
pub(crate) const DEMOTE_IDLE: Duration = Duration::from_mins(5);
