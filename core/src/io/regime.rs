//! The regime a run asks of its streams: intent, which `Shell::run` turns
//! into resources.

use crate::label;
use strum::{IntoStaticStr, VariantArray};

/// The IO regime of a run — intent, which `Shell::run` turns into resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RunIo {
    /// Clone the run's byte sinks from the ambient `shell.io`: the REPL and
    /// batch.
    Inherit,
    /// Mint fresh stdout/stderr buffers, returned in
    /// [`Report::Ran`](crate::protocol::Report::Ran)'s `captured`: exarch's
    /// tool runs.
    Capture,
}

/// The byte source a run's stdin reads from — orthogonal to [`RunIo`] (the
/// *output* regime) and to [`RequestedTerminalAccess`](crate::process::RequestedTerminalAccess) (foreground
/// authority).
///
/// A piped `ral -c` is `Denied` yet still reads its inherited pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RunStdin {
    /// The inherited fd 0 — a terminal, a pipe, or a redirected file.
    Inherit,
    /// Immediate EOF, a child's stdin wired to `/dev/null`, no fall-through to
    /// fd 0.
    Empty,
}
label!(RunIo);
label!(RunStdin);
