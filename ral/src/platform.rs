//! What the front-ends share to start a session, since `batch` and `repl` never
//! reach each other: the terminal probe, the in-process engine, and how ral
//! says that it could not go on.

use ral_core::carrier::{IdentityTransport, Transport as _};
use ral_core::fact::OWN_FAILURE;
use ral_core::io::terminal;
use ral_core::io::terminal::{InteractiveMode, TerminalState};
use ral_core::path::EnginePath;
use ral_core::process::SessionScope;
use ral_core::protocol::{Attach, EngineSpec, FreshSession};
use ral_core::shell::runtime::SessionHost;
use std::process::ExitCode;
use std::sync::Arc;

use crate::engine::ENGINE_DEFINITIONS;

/// Say why ral itself could not carry the session through: the status it ends with.
pub(crate) fn own_failure(why: impl std::fmt::Display) -> ExitCode {
    terminal::cmd_error("ral", &why.to_string());
    ExitCode::from(OWN_FAILURE.get())
}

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
