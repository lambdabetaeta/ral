//! Entry point for the `ral` shell binary.

mod batch;
#[cfg(unix)]
mod bridge;
mod cli;
mod command_at;
mod engine;
mod login;
mod platform;
mod protocol;
mod repl;
mod site;
mod startup;
mod surface;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod testkit;

use cli::Mode;
use ral_core::fact::OWN_FAILURE;
use std::process::ExitCode;

/// The prelude baked into this binary at build time by `build.rs`.
pub(crate) static PRELUDE: ral_core::shell::boot::BakedPrelude = ral_core::baked_prelude!();

/// musl's allocator slows the bundled `rg`; ripgrep's own remedy (jemalloc lacks i686).
#[cfg(all(feature = "ripgrep", target_env = "musl", target_pointer_width = "64"))]
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> ExitCode {
    run().unwrap_or_else(|ended_early| ended_early)
}

/// The session's status, or `Err` with that of a process that ended before it
/// had one.
fn run() -> Result<ExitCode, ExitCode> {
    startup::refuse_setuid()?;
    startup::enable_escapes();

    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    startup::serve_if_no_shell(&argv)?;

    let mode = Mode::from_argv(argv)?;
    if mode.adopts_login_env() {
        // SAFETY: nothing above starts a thread.
        unsafe { login::adopt_posix_profile() };
    }
    startup::warn_unreadable_env();

    match mode {
        Mode::Interactive(opts) => repl::run(&opts),
        Mode::Batch(opts) => batch::run(opts),
    }
}

/// Say why ral itself could not carry the session through: the status it ends with.
pub(crate) fn own_failure(why: impl std::fmt::Display) -> ExitCode {
    ral_core::io::terminal::cmd_error("ral", &why.to_string());
    ExitCode::from(OWN_FAILURE.get())
}
