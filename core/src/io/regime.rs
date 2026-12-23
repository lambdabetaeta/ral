//! A run's input and output modes.

use crate::label;
use strum::{IntoStaticStr, VariantArray};

/// Whether a run inherits or captures its output streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RunIo {
    /// Clone the shell's current output sinks.
    Inherit,
    /// Capture stdout and stderr in [`Report::Ran`](crate::protocol::Report::Ran).
    Capture,
    /// As `Capture`, but what the run returns is prompt text, so colour is
    /// made as for ral's own stdout.
    Prompt,
}

/// The run's input source, independent of
/// [`RequestedTerminalAccess`](crate::process::RequestedTerminalAccess).
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RunStdin {
    /// The inherited fd 0 — a terminal, a pipe, or a redirected file.
    Inherit,
    /// Immediate EOF; a child reads from the null device.
    Empty,
}
label!(RunIo);
label!(RunStdin);
