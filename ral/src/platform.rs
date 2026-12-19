//! Shared session bring-up helpers: terminal probing, the in-process attach,
//! and exit-code hints.
//!
//! Centralised here so the batch runner and the `repl/` submodules can reach
//! them through `crate::platform::*` without one path reaching into the
//! other's module.  Both Unix and Windows env-var fallbacks are encoded
//! explicitly.

use ral_core::data::FOValue;
use ral_core::io::terminal;
use ral_core::io::terminal::{InteractiveMode, TerminalState};
use ral_core::own::UserFile;
use ral_core::path::{EnginePath, XdgKind};
use ral_core::protocol::{Attach, EngineSpec, FreshSession};
use ral_core::shell::runtime::ExitHints;

use crate::site::{Silent, site};

/// Probe the terminal under the active `RAL_INTERACTIVE_MODE`, plumb
/// it into the diagnostic subsystem, and return both halves.  When
/// `warn` is set, an unrecognised mode value emits a shell warning;
/// callers in non-interactive modes pass `false` to stay quiet.
pub(crate) fn probe_terminal(warn: bool) -> (InteractiveMode, TerminalState) {
    let (mode, terminal, mode_warn) = TerminalState::probe_from_env();
    if warn && let Some(msg) = mode_warn {
        terminal::shell_warning(&msg);
    }
    terminal.seat();
    (mode, terminal)
}

/// An in-process engine's attach: its cwd and home are this process's own.
///
/// # Errors
/// When the process has no working directory, which a session cannot start
/// without: every relative path it reads is read against one.
pub(crate) fn local_attach(
    definition: &str,
    terminal: TerminalState,
    host_config: FOValue,
) -> Result<Attach, String> {
    let home = site!(Silent::EngineHome, ral_core::host::home()).unwrap_or_default();
    let cwd = ral_core::host::cwd()
        .ok_or("the working directory is unavailable, so no relative path could be read")?;
    Ok(Attach::fresh(
        EngineSpec {
            terminal,
            ..EngineSpec::new(definition, EnginePath::Host(home.into()))
        },
        FreshSession {
            host_config,
            ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
        },
    ))
}

static DEFAULT_EXIT_HINTS: &str = include_str!("../../data/exit-hints.txt");

/// Load exit-code hints: user override in data dir, else the embedded default.
/// No data base, or an override that cannot be read, is no override.
pub(crate) fn load_exit_hints() -> ExitHints {
    let text = UserFile::xdg("ral", XdgKind::Data, "exit-hints.txt")
        .ok()
        .and_then(|file| file.read().ok().flatten())
        .unwrap_or_default();
    let text = if text.is_empty() {
        DEFAULT_EXIT_HINTS
    } else {
        &text
    };
    ExitHints::from_text(text)
}
