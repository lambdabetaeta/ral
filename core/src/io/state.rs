//! A shell's three streams.

use super::{Sink, Source};

#[derive(Clone)]
pub(crate) struct Io {
    /// Where the running computation reads.
    pub stdin: Source,
    /// Where the running computation writes.
    pub stdout: Sink,
    /// Diagnostic output. Worker diagnostics are buffered and replayed by `await`.
    pub stderr: Sink,
}

impl Default for Io {
    /// No input; output to the inherited fds.
    fn default() -> Self {
        Self {
            stdin: Source::Empty,
            stdout: Sink::Stdout,
            stderr: Sink::Stderr,
        }
    }
}
