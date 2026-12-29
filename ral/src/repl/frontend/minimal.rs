//! Lines as the terminal's own line mode, a pipe or a file gives them.

use ral_core::io::without_terminator;
use ral_core::process::interrupt_epoch;
use std::io::{self, Write as _};

use super::super::prompt::PromptText;
use super::{Frontend, ReadOutcome, continues, entered, failed};

pub(in crate::repl) struct MinimalFrontend;

impl Frontend for MinimalFrontend {
    fn read(&mut self, prompt: &PromptText, _: bool) -> ReadOutcome {
        match read(prompt.shown()) {
            Ok(ReadOutcome::Line(line)) => entered(line),
            Ok(read) => read,
            Err(e) => failed(&e),
        }
    }
}

fn read(mut prompt: &str) -> io::Result<ReadOutcome> {
    let epoch = interrupt_epoch();
    #[cfg(unix)]
    let lines = LineReader::new(rustix::stdio::stdin(), epoch)?;
    #[cfg(windows)]
    let lines = LineReader;
    joined(|| {
        let mut out = io::stdout();
        let _ = out.write_all(prompt.as_bytes()).and_then(|()| out.flush());
        prompt = "> ";
        let line = lines.next()?;
        if interrupt_epoch() != epoch {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(line)
    })
}

/// Join lines, each with its terminator, into a complete input.  An empty one
/// is the end of input, which drops what is incomplete.
fn joined(mut next: impl FnMut() -> io::Result<String>) -> io::Result<ReadOutcome> {
    let mut input = String::new();
    loop {
        let line = next()?;
        if line.is_empty() {
            return Ok(if input.is_empty() {
                ReadOutcome::End(0)
            } else {
                ReadOutcome::Again
            });
        }
        input.push_str(&line[..without_terminator(line.as_bytes()).len()]);
        if !continues(&input) {
            return Ok(ReadOutcome::Line(input));
        }
        input.push('\n');
    }
}

#[cfg(windows)]
struct LineReader;

#[cfg(windows)]
impl LineReader {
    #[allow(clippy::unused_self, reason = "as the Unix reader is asked")]
    fn next(&self) -> io::Result<String> {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        Ok(line)
    }
}

/// Waits for input or a signal's cause.  It reads a byte at a time, since the
/// next command owns every byte after the line.
#[cfg(unix)]
struct LineReader<'fd> {
    input: std::os::fd::BorrowedFd<'fd>,
    /// The interrupts there were when the prompt was drawn.
    epoch: u64,
    /// Dropped before `heard`, which it writes to.
    _forward: ral_core::process::AmbientForward,
    heard: std::os::fd::OwnedFd,
}

#[cfg(unix)]
impl<'fd> LineReader<'fd> {
    /// An interrupt since `epoch` is heard as one that arrives later is.
    fn new(input: std::os::fd::BorrowedFd<'fd>, epoch: u64) -> io::Result<Self> {
        let (heard, tell) = ral_core::process::cloexec_pipe()?;
        let tell = std::os::fd::OwnedFd::from(tell);
        let forward = ral_core::process::forward_ambient(move |_| {
            let _ = rustix::io::write(&tell, &[0]);
        })?;
        if interrupt_epoch() != epoch {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(Self {
            input,
            epoch,
            _forward: forward,
            heard: heard.into(),
        })
    }

    /// The next line with its terminator; empty at the end of input.
    fn next(&self) -> io::Result<String> {
        let (mut line, mut byte) = (Vec::new(), [0]);
        while line.last() != Some(&b'\n') {
            if self.wait()? {
                return Err(io::ErrorKind::Interrupted.into());
            }
            match rustix::io::read(self.input, &mut byte) {
                Ok(0) => break,
                Ok(_) => line.push(byte[0]),
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                Err(e) => return Err(e.into()),
            }
        }
        String::from_utf8(line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Whether a cause was heard before input came.  An interrupt counts before
    /// it is forwarded: what follows it is the next prompt's.  `select`, since
    /// macOS polls no `/dev/tty`.
    fn wait(&self) -> io::Result<bool> {
        use rustix::event::{FdSetElement, FdSetIter, fd_set_insert, fd_set_num_elements, select};
        use std::os::fd::AsRawFd as _;
        let (input, heard) = (self.input.as_raw_fd(), self.heard.as_raw_fd());
        let end = input.max(heard) + 1;
        loop {
            let mut fds = vec![FdSetElement::default(); fd_set_num_elements(2, end)];
            fd_set_insert(&mut fds, input);
            fd_set_insert(&mut fds, heard);
            // SAFETY: both descriptors are open throughout.
            match unsafe { select(end, Some(&mut fds), None, None, None) } {
                Ok(_) => {
                    return Ok(interrupt_epoch() != self.epoch
                        || FdSetIter::new(&fds).any(|fd| fd == heard));
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line asks for as many more as complete it: a trailing `?` continues
    /// as a trailing `|` does.  An end drops what is incomplete, and an
    /// interrupt between lines drops it too.
    #[test]
    fn a_line_is_continued_until_it_is_complete_or_abandoned() {
        let line = |text: &str| Ok(ReadOutcome::Line(text.into()));
        for (lines, outcome) in [
            (vec![Ok("echo hi\n")], line("echo hi")),
            (
                vec![Ok("echo a ?\r\n"), Ok("echo b\n")],
                line("echo a ?\necho b"),
            ),
            (
                vec![Ok("{ echo a\n"), Ok("echo b\n"), Ok("}")],
                line("{ echo a\necho b\n}"),
            ),
            (vec![Ok("")], Ok(ReadOutcome::End(0))),
            (vec![Ok("echo hi |\n"), Ok("")], Ok(ReadOutcome::Again)),
            (
                vec![Ok("echo hi |\n"), Err(io::ErrorKind::Interrupted)],
                Err(io::ErrorKind::Interrupted),
            ),
        ] {
            let mut lines = lines.into_iter();
            let got = joined(|| {
                let next = lines.next().expect("asked for too much");
                next.map(str::to_owned).map_err(io::Error::from)
            });
            assert_eq!(got.map_err(|e| e.kind()), outcome);
            assert!(lines.next().is_none(), "asked for too little");
        }
    }

    /// Each line takes its own bytes and no more; one that is not UTF-8 costs
    /// only itself; after an interrupt, none is taken.
    #[cfg(unix)]
    #[test]
    fn a_line_leaves_what_was_typed_ahead() {
        use std::os::fd::AsFd as _;
        let (read, mut write) = ral_core::process::cloexec_pipe().unwrap();
        write.write_all(b"first\nbad\xff\n\xe7\x95\x8c").unwrap();
        drop(write);
        let epoch = interrupt_epoch();
        let kind = |e: io::Error| e.kind();
        let interrupted = LineReader::new(read.as_fd(), epoch.wrapping_sub(1));
        assert_eq!(
            interrupted.map(drop).map_err(kind),
            Err(io::ErrorKind::Interrupted)
        );
        let lines = LineReader::new(read.as_fd(), epoch).unwrap();
        for line in [
            Ok("first\n"),
            Err(io::ErrorKind::InvalidData),
            Ok("界"),
            Ok(""),
        ] {
            assert_eq!(lines.next().map_err(kind), line.map(str::to_owned));
        }
    }
}
