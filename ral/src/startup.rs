//! What a process owes the OS, and whether it is a shell at all, before its
//! arguments are read.
//!
//! `ral` re-execs itself to be several things that are not a shell: a socket
//! engine, a pipeline anchor, a bundled uutils tool, an OS-sandbox stage, a
//! test helper. Core's `invocation::serve` serves each, never reaching clap,
//! which would reject the argv that summoned it. Exarch opens through the same
//! dispatch.

use crate::engine::ENGINE_DEFINITIONS;
use ral_core::errln;
use std::ffi::OsString;
use std::process::ExitCode;

/// The shell inherits the caller's environment and must not run with
/// privileges the user did not request — and neither must any of the re-exec
/// children below, so this is asked first of all.
#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "only Unix has setuid")
)]
pub(crate) fn refuse_setuid() -> Result<(), ExitCode> {
    #[cfg(unix)]
    if rustix::process::geteuid() != rustix::process::getuid() {
        // Not `own_failure`, which would open the terminal under those privileges.
        errln!("ral: refusing to run setuid");
        return Err(ExitCode::from(ral_core::fact::OWN_FAILURE.get()));
    }
    Ok(())
}

/// Have a Windows console read ANSI escapes; other terminals do already.
pub(crate) fn enable_escapes() {
    #[cfg(windows)]
    ral_core::io::terminal::enable_virtual_terminal_processing();
}

/// Serve a process that is no shell, by its name or by its first argument:
/// `Err` is the status it ends with.
pub(crate) fn serve_if_no_shell(argv: &[OsString]) -> Result<(), ExitCode> {
    #[cfg(unix)]
    crate::bridge::serve(argv)?;
    ral_core::invocation::serve(&ral_core::classify(argv), &ENGINE_DEFINITIONS)
        .map_or(Ok(()), |code| Err(ExitCode::from(code)))
}

/// Diagnose the host values ral cannot read as text.
pub(crate) fn warn_unreadable_env() {
    for (key, consequence) in [
        (
            "PATH",
            "ral cannot search it and a command must be named by its path",
        ),
        ("HOME", "`~` is an error"),
    ] {
        if ral_core::host::var_os(key).is_some_and(|v| v.into_string().is_err()) {
            errln!(
                "ral: warning: {key} is not valid UTF-8, so {consequence}; programs ral starts still receive it unchanged"
            );
        }
    }
}
