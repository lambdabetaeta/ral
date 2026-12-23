//! Minimal stdin frontend for dumb terminals and `RAL_INTERACTIVE_MODE=minimal`.
//!
//! Bypasses rustyline's editor entirely; reads from canonical stdin with no
//! raw-mode termios, no DECSET sequences, and no line editing — just
//! `read_line` with a `> ` continuation prompt.  Independent of the
//! plugin runtime; ghost text, highlights, and plugin keybindings are
//! unavailable here.

use ral_core::carrier::Transport;
use ral_core::io::terminal;
use ral_core::process::interrupt_epoch;
use ral_core::syntax::parser::needs_continuation;
use std::io::Write;

use super::super::prompt::PromptText;
use super::{EditBuffer, Frontend, Read, report_invalid_utf8};

pub(in crate::repl) struct MinimalFrontend;

/// One backend-supplied continuation read, classified for [`join_continuation`].
enum Continuation {
    /// Another line to fold into the buffer.
    Line(String),
    /// Ctrl-C abandons the entire logical input.
    Interrupt,
    /// EOF / read error: abandon the partial buffer, yielding an empty input
    /// for the session to skip.
    Discard,
}

/// Fold continuation lines into `first` until the buffer is a complete
/// input, joining with newlines.  The backend owns the actual read via `next`.
fn join_continuation(first: String, mut next: impl FnMut() -> Continuation) -> Option<String> {
    let mut buf = first;
    while needs_continuation(&buf) {
        match next() {
            Continuation::Line(line) => {
                buf.push('\n');
                buf.push_str(&line);
            }
            Continuation::Interrupt => return None,
            Continuation::Discard => return Some(String::new()),
        }
    }
    Some(buf)
}

impl Frontend for MinimalFrontend {
    fn read(
        &mut self,
        _engine: &dyn Transport,
        prompt: &PromptText,
        _pending: Option<EditBuffer>,
        #[cfg(unix)] input: &mut super::Input,
    ) -> Read {
        #[cfg(windows)]
        let stdin = std::io::stdin();
        let epoch = interrupt_epoch();
        #[cfg_attr(windows, allow(unused_mut))]
        let mut read_line = |line: &mut String| {
            #[cfg(unix)]
            {
                input.read_line(line, epoch)
            }
            #[cfg(windows)]
            {
                stdin.read_line(line)
            }
        };
        let write_prompt = |s: &str| {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(s.as_bytes());
            let _ = out.flush();
        };
        let trim = |mut s: String| {
            s.truncate(ral_core::io::without_terminator(s.as_bytes()).len());
            s
        };

        write_prompt(prompt.styled());
        let mut line = String::new();
        match read_line(&mut line) {
            Ok(0) => return Read::End(0),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Read::Interrupt,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                report_invalid_utf8(&e);
                return Read::Interrupt;
            }
            Err(e) => {
                terminal::cmd_error("ral", &e.to_string());
                return Read::End(1);
            }
        }
        if interrupt_epoch() != epoch {
            return Read::Interrupt;
        }

        join_continuation(trim(line), || {
            write_prompt("> ");
            let mut cont = String::new();
            match read_line(&mut cont) {
                Ok(0) => Continuation::Discard,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Continuation::Interrupt,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    report_invalid_utf8(&e);
                    Continuation::Discard
                }
                Err(e) => {
                    terminal::cmd_error("ral", &e.to_string());
                    Continuation::Discard
                }
                Ok(_) if interrupt_epoch() != epoch => Continuation::Interrupt,
                Ok(_) => Continuation::Line(trim(cont)),
            }
        })
        .map_or(Read::Interrupt, Read::Line)
    }
}

#[cfg(test)]
mod tests {
    use super::{Continuation, join_continuation};

    /// A line asks for as many more as complete it: a trailing `?` continues
    /// as a trailing `|` does.  An end abandons the buffer, and an interrupt
    /// the prompt with it.
    #[test]
    fn a_line_is_continued_until_it_is_complete_or_abandoned() {
        let line = |text: &str| Continuation::Line(text.into());
        for (first, more, joined) in [
            ("echo hi", vec![], Some("echo hi")),
            ("echo a ?", vec![line("echo b")], Some("echo a ?\necho b")),
            (
                "{ echo a",
                vec![line("echo b"), line("}")],
                Some("{ echo a\necho b\n}"),
            ),
            ("echo hi |", vec![Continuation::Discard], Some("")),
            ("echo hi |", vec![Continuation::Interrupt], None),
        ] {
            let mut more = more.into_iter();
            let out = join_continuation(first.into(), || more.next().expect("asked for too much"));
            assert_eq!(out.as_deref(), joined, "{first:?}");
            assert!(more.next().is_none(), "{first:?}: asked for too little");
        }
    }
}
