//! Lines as the terminal's own line mode, a pipe or a file gives them.

use ral_core::io::{Sink, say, without_terminator};
use ral_core::process::{Scope, ScopeNode, until_a_signal};
use std::io;

use super::super::prompt::PromptText;
#[cfg(unix)]
use super::wake::Wake;
use super::{Frontend, ReadOutcome, continues, entered, failed};

pub(in crate::repl) struct MinimalFrontend;

impl Frontend for MinimalFrontend {
    fn read(&mut self, prompt: &PromptText, _: &Scope) -> (ReadOutcome, ScopeNode) {
        let line = until_a_signal();
        let read = match read(prompt.shown(), &line) {
            Ok(ReadOutcome::Line(line)) => entered(line),
            Ok(read) => read,
            Err(e) => failed(&e),
        };
        (read, line)
    }
}

fn read(mut prompt: &str, scope: &Scope) -> io::Result<ReadOutcome> {
    #[cfg(unix)]
    let lines = LineReader::new(rustix::stdio::stdin(), scope)?;
    #[cfg(windows)]
    let lines = LineReader;
    joined(|| {
        say(scope, Sink::Stdout, prompt);
        prompt = "> ";
        let line = lines.next();
        // Asked first: a read cut short is no failure.
        if scope.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        line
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

/// Waits for input until its scope is struck.  It reads a byte at a time, since
/// the next command owns every byte after the line.
#[cfg(unix)]
struct LineReader<'a> {
    input: std::os::fd::BorrowedFd<'a>,
    scope: &'a Scope,
    wake: Wake,
}

#[cfg(unix)]
impl<'a> LineReader<'a> {
    fn new(input: std::os::fd::BorrowedFd<'a>, scope: &'a Scope) -> io::Result<Self> {
        let wake = Wake::new(|_| true, libc::SIGURG)?;
        Ok(Self { input, scope, wake })
    }

    /// The next line with its terminator; empty at the end of input.
    fn next(&self) -> io::Result<String> {
        let line = self.wake.reading(|| -> io::Result<Vec<u8>> {
            let (mut line, mut byte) = (Vec::new(), [0]);
            while line.last() != Some(&b'\n') {
                if !self.ready()? {
                    continue;
                }
                match rustix::io::read(self.input, &mut byte) {
                    Ok(0) => break,
                    Ok(_) => line.push(byte[0]),
                    Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(line)
        })?;
        String::from_utf8(line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Wait for input or a strike, asking the scope on both sides; `false` if a
    /// signal cut the wait.  `select`, since macOS polls no `/dev/tty`.
    fn ready(&self) -> io::Result<bool> {
        use rustix::event::{FdSetElement, fd_set_insert, fd_set_num_elements, select};
        use std::os::fd::AsRawFd as _;
        let ask = || (self.scope.poll()).map_err(|_| io::Error::from(io::ErrorKind::Interrupted));
        let input = self.input.as_raw_fd();
        let mut fds = vec![FdSetElement::default(); fd_set_num_elements(1, input + 1)];
        fd_set_insert(&mut fds, input);
        ask()?;
        // SAFETY: the descriptor is open throughout.
        match unsafe { select(input + 1, Some(&mut fds), None, None, None) } {
            Ok(_) => ask().map(|()| true),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(e) => Err(e.into()),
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
    /// only itself; under a struck scope, none is taken.
    #[cfg(unix)]
    #[test]
    fn a_line_leaves_what_was_typed_ahead() {
        use ral_core::process::{CancelCause, SessionScope};
        use std::io::Write as _;
        use std::os::fd::AsFd as _;
        let (read, mut write) = ral_core::process::cloexec_pipe().unwrap();
        write.write_all(b"first\nbad\xff\n\xe7\x95\x8c").unwrap();
        drop(write);
        let kind = |e: io::Error| e.kind();
        let [struck, live] = [(); 2].map(|()| SessionScope::default().child());
        struck.cancel(CancelCause::Interrupted);
        let interrupted = LineReader::new(read.as_fd(), &struck).unwrap().next();
        assert_eq!(interrupted.map_err(kind), Err(io::ErrorKind::Interrupted));
        let lines = LineReader::new(read.as_fd(), &live).unwrap();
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
