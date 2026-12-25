//! Byte input for a pipeline stage.

use std::fs::File;
use std::io::{self, Read};

use crate::process::{Scope, StdioSpec, TerminalInput};
#[cfg(unix)]
use std::os::fd::OwnedFd as Owned;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle as Owned;

/// Where a stage's byte input comes from.
///
/// `Terminal` reads the inherited terminal. `Reader` covers redirects and
/// inherited non-terminal input. `Empty` supplies EOF independently of
/// foreground authority and uses the null device for children.
pub enum Source {
    Terminal,
    Empty,
    Reader(SourceReader),
}

/// A pipe or file, read only through [`Self::interruptible`].
pub struct SourceReader(File);

/// A [`SourceReader`] whose reads fail with the [`Cancellation`](crate::process::Cancellation)
/// in force on its scope.
pub(crate) struct ScopedReader {
    file: File,
    scope: Scope,
}

impl Source {
    /// Withhold only terminal input; pipes and explicit EOF belong to the caller.
    pub(crate) fn offered(&self, input: TerminalInput) -> &Self {
        match (input, self) {
            (TerminalInput::Withheld, Self::Terminal) => &Self::Empty,
            (TerminalInput::Readable, Self::Terminal)
            | (TerminalInput::Readable | TerminalInput::Withheld, Self::Reader(_) | Self::Empty) => {
                self
            }
        }
    }

    /// Configure a child's stdin. Readers lend a duplicate of their descriptor;
    /// the source remains with the parent.
    ///
    /// # Errors
    /// Returns `Err` if duplicating the descriptor fails.
    pub(crate) fn child_stdio(&self) -> io::Result<StdioSpec> {
        match self {
            Self::Empty => Ok(StdioSpec::Null),
            Self::Terminal => Ok(StdioSpec::Inherit),
            Self::Reader(reader) => reader.0.try_clone().map(StdioSpec::from_owned),
        }
    }

    /// Duplicate the reader without consuming the stage's input source.
    /// Return `None` for `Terminal` and `Empty`.
    ///
    /// # Errors
    /// Returns `Err` if duplicating the underlying pipe or file fails.
    pub(crate) fn reader(&self) -> io::Result<Option<SourceReader>> {
        match self {
            Self::Terminal | Self::Empty => Ok(None),
            Self::Reader(r) => r.try_clone().map(Some),
        }
    }
}

impl SourceReader {
    pub(crate) fn pipe(r: os_pipe::PipeReader) -> Self {
        Self::file(File::from(Owned::from(r)))
    }

    pub(crate) fn file(file: File) -> Self {
        Self(file)
    }

    /// Stream `bytes` from a writer thread so writes can exceed pipe capacity.
    /// Closing the reader lets the writer exit early.
    ///
    /// # Errors
    /// Returns `Err` if the pipe or the thread cannot be created.
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> io::Result<Self> {
        use std::io::Write as _;
        let (reader, mut writer) = crate::process::cloexec_pipe()?;
        std::thread::Builder::new()
            .name("ral-bytes-source".into())
            .spawn(move || {
                // A broken pipe means the reader stopped early, which is fine.
                let _ = writer.write_all(&bytes);
            })?;
        Ok(Self::pipe(reader))
    }

    pub(crate) fn interruptible(self, scope: Scope) -> ScopedReader {
        ScopedReader {
            file: self.0,
            scope,
        }
    }

    /// # Errors
    /// Returns `Err` if duplicating the pipe or file fails.
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }
}

impl Read for ScopedReader {
    /// The scope is polled before each read, even of a ready stream, and again
    /// at an end of file, which the cause may have brought about.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            // Never `Interrupted`, which readers retry.
            self.scope.poll().map_err(io::Error::other)?;
            if let Some(n) = try_read(&mut self.file, &self.scope, buf)?
                && (n > 0 || !self.scope.is_cancelled())
            {
                return Ok(n);
            }
        }
    }
}

/// Read once the fd is ready within a slice; `None` if the slice ends first,
/// or a signal cuts the read.
#[cfg(unix)]
fn try_read(fd: &mut File, _: &Scope, buf: &mut [u8]) -> io::Result<Option<usize>> {
    use rustix::event::PollFlags;
    if super::poll_slice(&*fd, PollFlags::IN)?.is_none() {
        return Ok(None);
    }
    match fd.read(buf) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(None),
        r => r.map(Some),
    }
}

/// Read; `None` if an interrupt aborted the `ReadFile`, which took nothing.
#[cfg(windows)]
fn try_read(fd: &mut File, scope: &Scope, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match super::blocking(scope, || fd.read(buf)) {
        Err(e) if super::aborted(&e) => Ok(None),
        r => r.map(Some),
    }
}

impl From<SourceReader> for crate::process::StdioSpec {
    fn from(r: SourceReader) -> Self {
        Self::from_owned(r.0)
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::process::{CancelCause, Cancellation, SessionScope};
    use std::io::Write as _;

    #[test]
    fn a_ready_read_under_a_cause_is_that_stop() {
        let (r, mut w) = crate::process::cloexec_pipe().expect("data pipe");
        let scope = SessionScope::default().child();
        let mut reader = SourceReader::pipe(r).interruptible(Scope::clone(&scope));
        w.write_all(b"pending").expect("write");
        scope.cancel(CancelCause::Interrupted);
        let error = reader.read(&mut [0u8; 8]).expect_err("stopped");
        let stop = error.downcast::<Cancellation>().expect("the stop");
        assert_eq!(
            (stop.cause, stop.owner),
            (CancelCause::Interrupted, scope.id())
        );
    }

    /// Whether the writer outlives the cause or dies of it.
    #[test]
    fn a_scoped_read_to_end_stops_at_the_cause() {
        for closes in [false, true] {
            let (r, mut w) = crate::process::cloexec_pipe().expect("data pipe");
            let scope = SessionScope::default().child();
            let mut reader = SourceReader::pipe(r).interruptible(Scope::clone(&scope));
            w.write_all(b"hi").expect("write");
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(crate::process::POLL_SLICE / 2);
                scope.cancel(CancelCause::Interrupted);
                (!closes).then_some(w)
            });
            let error = reader.read_to_end(&mut Vec::new()).expect_err("stopped");
            assert!(error.downcast::<Cancellation>().is_ok());
            canceller.join().unwrap();
        }
    }

    #[test]
    fn reader_borrows_rather_than_takes_a_pipe_source() {
        let (r, mut w) = crate::process::cloexec_pipe().expect("data pipe");
        let source = Source::Reader(SourceReader::pipe(r));
        let scope = SessionScope::default().child();
        let duplicate = || {
            let reader = source.reader().expect("reader").expect("some reader");
            reader.interruptible(Scope::clone(&scope))
        };
        let (mut first, mut second) = (duplicate(), duplicate());
        w.write_all(b"ab").expect("write");

        let mut buf = [0u8; 1];
        first
            .read_exact(&mut buf)
            .expect("read from first duplicate");
        assert_eq!(&buf, b"a");
        second
            .read_exact(&mut buf)
            .expect("read from second duplicate");
        assert_eq!(&buf, b"b");
    }
}
