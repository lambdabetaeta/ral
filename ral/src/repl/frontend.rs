//! Where a line comes from: rustyline on a terminal it can drive, and the
//! terminal's own line mode elsewhere.

mod minimal;
mod rustyline;
#[cfg(unix)]
mod wake;

pub(super) use self::rustyline::RustylineFrontend;
pub(super) use minimal::MinimalFrontend;

use ral_core::fact::OWN_FAILURE;
use ral_core::io::terminal;
use ral_core::process::{Scope, ScopeNode};
use ral_core::sync::LockExt as _;
use ral_core::syntax::parser::needs_continuation;
use std::io;

use super::prompt::PromptText;
#[cfg(unix)]
use super::session::claim_terminal;

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum ReadOutcome {
    Line(String),
    /// Prompt again: Ctrl-C, input that is not UTF-8, a refused line, or a key that ran a hook.
    Again,
    /// The session ends with this status.
    End(u8),
}

pub(super) trait Frontend {
    /// The next input, and the scope that it and its hooks run within.  A
    /// cancelled `last` drops what was queued to run.
    fn read(&mut self, prompt: &PromptText, last: &Scope) -> (ReadOutcome, ScopeNode);
}

/// Whether `line` is to be continued; one that will be refused is not.
pub(super) fn continues(line: &str) -> bool {
    needs_continuation(line) && terminal::UNENDED.lock_ignore_poison().as_deref() == Some("")
}

/// `line` as it was entered, unless a confined command left unread what was typed
/// before it, and no editor has shown that.
fn entered(line: String) -> ReadOutcome {
    let begun = terminal::UNENDED
        .lock_ignore_poison()
        .replace(String::new());
    if begun.is_some_and(|begun| begun.is_empty()) {
        return ReadOutcome::Line(line);
    }
    let why = "not run: the command before ended without reading all you typed; type it again";
    terminal::cmd_error("ral", why);
    ReadOutcome::Again
}

/// What a failed read comes to.
fn failed(error: &io::Error) -> ReadOutcome {
    match error.kind() {
        io::ErrorKind::Interrupted => {
            // The line's start goes with it; a refusal that is owed does not.
            if let Some(begun) = terminal::UNENDED.lock_ignore_poison().as_mut() {
                begun.clear();
            }
            ReadOutcome::Again
        }
        io::ErrorKind::InvalidData => {
            terminal::cmd_error(
                "ral",
                &format!("input is not valid UTF-8 and was discarded: {error}"),
            );
            ReadOutcome::Again
        }
        // A read from the background, or a terminal that has gone: the status of
        // a SIGHUP, whichever is heard first.
        #[cfg(unix)]
        _ if error.raw_os_error() == Some(libc::EIO) => match claim_terminal() {
            Ok(()) => ReadOutcome::Again,
            Err(_) => ReadOutcome::End(143),
        },
        _ => {
            terminal::cmd_error("ral", &error.to_string());
            ReadOutcome::End(OWN_FAILURE.get())
        }
    }
}
