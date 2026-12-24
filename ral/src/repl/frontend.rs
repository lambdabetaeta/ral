//! Where a line comes from: rustyline on a terminal it can drive, and the
//! terminal's own line mode elsewhere.

mod minimal;
mod rustyline;

pub(super) use self::rustyline::RustylineFrontend;
pub(super) use minimal::MinimalFrontend;

use ral_core::fact::OWN_FAILURE;
use ral_core::io::terminal;
use std::io;

use super::prompt::PromptText;

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum Read {
    Line(String),
    /// Prompt again: Ctrl-C, input that is not UTF-8, or a key that ran a hook.
    Again,
    /// The session ends with this status.
    End(u8),
}

pub(super) trait Frontend {
    /// `interrupted` is whether there was a Ctrl-C since the last read.
    fn read(&mut self, prompt: &PromptText, interrupted: bool) -> Read;
}

/// What a failed read comes to.
fn failed(error: &io::Error) -> Read {
    match error.kind() {
        io::ErrorKind::Interrupted => Read::Again,
        io::ErrorKind::InvalidData => {
            terminal::cmd_error(
                "ral",
                &format!("input is not valid UTF-8 and was discarded: {error}"),
            );
            Read::Again
        }
        // The terminal has gone: the status of a SIGHUP, whichever is heard first.
        #[cfg(unix)]
        _ if error.raw_os_error() == Some(libc::EIO) => Read::End(143),
        _ => {
            terminal::cmd_error("ral", &error.to_string());
            Read::End(OWN_FAILURE.get())
        }
    }
}
