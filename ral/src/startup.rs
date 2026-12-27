//! What kind of process this one is, and what it owes the OS before it asks.
//!
//! `ral` re-execs itself to be several things that are not a shell: a socket
//! engine, a pipeline anchor, a bundled uutils tool, an OS-sandbox stage, a
//! test helper. Core's `invocation::serve` serves each and exits, never reaching
//! clap — which would reject the argv that summoned it. Exarch opens through
//! the same dispatch.

use crate::cli::Mode;
use crate::engine::ENGINE_DEFINITIONS;
#[cfg(unix)]
use crate::site::{Silent, site};
use ral_core::errln;
use std::ffi::OsString;
use std::process::ExitCode;

/// What a `ral` process turned out to be.
pub(crate) enum Invocation {
    /// A shell session, in the mode its arguments name.
    Session(Mode),
    /// Not the shell: a re-exec child that has already done its work, or an
    /// invocation refused before it could become one. Exit with this code.
    Exit(ExitCode),
}

/// The shell inherits the caller's environment and must not run with
/// privileges the user did not request — and neither must any of the re-exec
/// children below, so this is asked first of all.
pub(crate) fn refuse_setuid() {
    #[cfg(unix)]
    if rustix::process::geteuid() != rustix::process::getuid() {
        errln!("ral: refusing to run setuid");
        site!(
            Silent::SetuidExit,
            std::process::exit(ral_core::fact::OWN_FAILURE.get().into())
        );
    }
}

/// The process-wide dispositions every `ral` adopts: SIGPIPE stays ignored in
/// the shell, and a re-exec'd tool resets it for itself.
pub(crate) fn adopt_process_dispositions() {
    #[cfg(windows)]
    ral_core::io::terminal::enable_virtual_terminal_processing();
}

/// Serve whichever re-exec child this process is, or read argv as a shell
/// invocation.
pub(crate) fn identify() -> Invocation {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = ral_core::invocation::serve(&ral_core::classify(&argv), &ENGINE_DEFINITIONS)
    {
        return Invocation::Exit(ExitCode::from(code));
    }
    match text_args(argv) {
        Ok(args) => Mode::from_argv(&args).map_or_else(Invocation::Exit, Invocation::Session),
        Err(refusal) => {
            errln!("{refusal}");
            Invocation::Exit(crate::own_failure())
        }
    }
}

/// argv as text. ral's arguments become strings, so one that is not UTF-8 is
/// refused rather than mangled.
fn text_args(argv: Vec<OsString>) -> Result<Vec<String>, String> {
    argv.into_iter()
        .enumerate()
        .map(|(i, arg)| {
            arg.into_string().map_err(|arg| {
                // `{arg:?}`, not `.display()`: `Display` would paper over the
                // fault with the very U+FFFD substitution being refused.
                #[allow(
                    clippy::unnecessary_debug_formatting,
                    reason = "the escaped, lossless spelling is what names a non-UTF-8 argument"
                )]
                let quoted = format!("{arg:?}");
                format!("ral: argument {} is not UTF-8 text: {quoted}", i + 1)
            })
        })
        .collect()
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
