//! A confined program's streams.

use super::{Connection, OutFd, Sink, Stderr, StdioSpec};
use crate::process::TerminalSnapshot;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;

use rustix::stdio;
use rustix::termios::{isatty, tcgetpgrp};

/// `stream` if it is no terminal, whatever it was opened as. A private one
/// stands in for the person's where `loan` allows; else the terminal comes back.
fn admit(
    stream: StdioSpec,
    inherited: BorrowedFd<'_>,
    loan: &mut Option<TerminalSnapshot>,
) -> io::Result<Result<StdioSpec, OwnedFd>> {
    let Some(fd) = stream.fd(inherited).filter(|fd| isatty(fd)) else {
        return Ok(Ok(stream));
    };
    match loan {
        Some(loan) if is_persons(fd) => Ok(Ok(StdioSpec::Owned(loan.private()?))),
        _ => Ok(Err(fd.try_clone_to_owned()?)),
    }
}

/// Whether `fd` is ral's controlling terminal: only its session can ask.
fn is_persons(fd: BorrowedFd<'_>) -> bool {
    tcgetpgrp(fd).is_ok()
}

impl Connection {
    /// The same streams for a confined program. An input that it may not read is
    /// empty, and an output that it may not hold is a pipe to ral.
    pub(crate) fn enclose(self, loan: &mut Option<TerminalSnapshot>) -> io::Result<Self> {
        let mut drains = self.drains;
        let mut drained = |terminal: OwnedFd, fd| {
            let sink = Sink::File(Arc::new(File::from(terminal)));
            drains.pipe(sink, fd)
        };
        let stdin = admit(self.stdin, stdio::stdin(), loan)?;
        let stdout = admit(self.stdout, stdio::stdout(), loan)?;
        let stderr = match self.stderr {
            Stderr::Stdout => Stderr::Stdout,
            Stderr::Separate(stderr) => match admit(stderr, stdio::stderr(), loan)? {
                Ok(stderr) => Stderr::Separate(stderr),
                // One pipe for both, or their lines could change places.
                Err(terminal)
                    if is_persons(terminal.as_fd())
                        && stdout.as_ref().is_err_and(|out| is_persons(out.as_fd())) =>
                {
                    Stderr::Stdout
                }
                Err(terminal) => Stderr::Separate(drained(terminal, OutFd::Stderr)?),
            },
        };
        let stdout = stdout.or_else(|terminal| drained(terminal, OutFd::Stdout))?;
        Ok(Self {
            stdin: stdin.unwrap_or(StdioSpec::Null),
            stdout,
            stderr,
            drains,
        })
    }
}
