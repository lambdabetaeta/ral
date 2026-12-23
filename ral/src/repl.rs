//! Interactive read-eval-print loop for the `ral` shell.
//!
//! Public surface is one function: [`run_interactive`].  The real work
//! lives in [`session::Session`], which boots an engine and drives the loop,
//! holding no `Shell`: it speaks only the protocol.
//!
//! Submodules factor out orthogonal concerns:
//! - [`above`]    -- What is printed above the prompt, by workers and Tab.
//! - [`completion`] -- Frontend-neutral completion engine (classification,
//!   candidate sources, prefix matching, fuzzy fallback) shared by every surface.
//! - [`complete`] -- The rustyline adapter over [`completion`]: completer,
//!   ghost-text hinter, and plugin syntax highlighting.
//! - [`cursor`]   -- The zsh-style partial-line marker before each prompt.
//! - [`exec`]     -- One input line's dispatch and its lifecycle hooks.
//! - [`frontend`] -- The `Frontend` trait and its implementations.
//! - [`highlight_style`] -- The named highlight styles a plugin may paint with.
//! - [`history`] -- The lines entered, and their file.
//! - [`host`]     -- The REPL's `Host`: enquiries, surfaces, hook dispatch.
//! - [`keybinding`] -- Plugin keybinding dispatch.
//! - [`plugin`]   -- Plugin runtime state and hook machinery, host-side.
//! - [`prompt`]   -- Prompt rendering.
//! - [`session`]  -- The REPL state machine driving the loop.

mod above;
mod complete;
mod completion;
mod cursor;
mod exec;
mod frontend;
mod highlight_style;
mod history;
mod host;
mod keybinding;
mod plugin;
mod prompt;
mod session;

use session::Session;
use std::process::ExitCode;
#[cfg(test)]
pub(crate) use {
    exec::line_run,
    host::ReplHost,
    plugin::{PluginRuntime, lock},
};

/// Enter the interactive REPL, returning the exit code to hand the OS.
pub(crate) fn run_interactive(opts: &crate::cli::InteractiveOpts) -> ExitCode {
    match Session::boot(opts) {
        Ok(session) => session.run(),
        Err(code) => code,
    }
}
