//! Shared session bring-up helpers: terminal probing and the in-process
//! engine.
//!
//! Centralised here so the batch runner and the `repl/` submodules can reach
//! them through `crate::platform::*` without one path reaching into the
//! other's module.  Both Unix and Windows env-var fallbacks are encoded
//! explicitly.

use ral_core::carrier::{IdentityTransport, Transport as _};
use ral_core::io::terminal;
use ral_core::io::terminal::{InteractiveMode, TerminalState};
use ral_core::path::EnginePath;
use ral_core::process::SessionScope;
use ral_core::protocol::{Attach, EngineSpec, FreshSession};
use ral_core::shell::runtime::SessionHost;
use std::process::ExitCode;
use std::sync::Arc;

use crate::engine::ENGINE_DEFINITIONS;
use crate::own_failure;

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

/// Boot `definition`'s engine in this process, at this process's own cwd, its
/// workers delivering to `host`.
///
/// # Errors
/// The status ral ends with, its reason already said. One is a process that has
/// no working directory: every relative path a session reads is read against it.
pub(crate) fn boot_engine(
    definition: &str,
    terminal: TerminalState,
    root: SessionScope,
    host: Arc<dyn SessionHost>,
) -> Result<IdentityTransport, ExitCode> {
    let cwd = ral_core::host::cwd().ok_or_else(|| {
        own_failure("the working directory is unavailable, so no relative path could be read")
    })?;
    let attach = Attach::fresh(
        EngineSpec {
            terminal,
            ..EngineSpec::new(definition)
        },
        FreshSession::new(EnginePath::Host(cwd.into_inner())),
    );
    let engine = IdentityTransport::boot(&ENGINE_DEFINITIONS, attach, root).map_err(own_failure)?;
    engine.set_session_host(host);
    Ok(engine)
}
