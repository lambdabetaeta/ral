//! Shared builtin argument, IO, and conversion helpers.

use crate::error::Error;
use crate::fact::{
    IoOperation, IoSubject, Projection, RegexCause, RegexFailure, StandardStream, StateFailure,
    Utf8Subject,
};
use crate::io::Source;
use crate::process::Cancellation;
use crate::shell::runtime::{Break, Settled, Shell, Value, decode_utf8_strict};

/// Decode a list of byte values, one `Int` per byte.
pub(crate) fn as_byte_list(val: &Value, ctx: &str) -> Settled<Vec<u8>> {
    let items = val.as_list(ctx)?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            item.expect_in::<u8>(ctx, 0, 255)
                .map_err(|error| error.at(Projection::Index(index.into())).into())
        })
        .collect()
}

/// Resolve stdin to its installed reader, EOF for `Empty`, or an error for a terminal.
pub(crate) fn stdin_reader(name: &str, shell: &Shell) -> Settled<Box<dyn std::io::BufRead>> {
    if matches!(shell.io().stdin, Source::Terminal) {
        return Err(Error::new(StateFailure::NoByteInput(name.into())).into());
    }
    let Some(reader) = shell.io().stdin.reader().map_err(|e| {
        Error::io(
            IoOperation::Duplicate,
            IoSubject::Stream(StandardStream::Stdin),
            &e,
        )
    })?
    else {
        return Ok(Box::new(std::io::empty()));
    };
    // Bound to the scope in focus, so a cleanup's reads are masked with it.
    let reader = reader.interruptible(shell.scope().clone());
    Ok(Box::new(std::io::BufReader::new(reader)))
}

/// The stop a scoped read carries, else the failure of `name`'s read of
/// `subject`.
pub(crate) fn read_failure(error: std::io::Error, subject: IoSubject, name: &str) -> Break {
    match error.downcast::<Cancellation>() {
        Ok(stop) => stop.into(),
        Err(error) => Error::io(IoOperation::Read, subject, &error)
            .with_context(name)
            .into(),
    }
}

/// Read lines, removing terminators with [`crate::io::without_terminator`].
/// The final line need not be terminated.  A line must be UTF-8, and no
/// sequence spans a line feed.
pub(crate) fn read_lines<R: std::io::BufRead>(
    name: &'static str,
    mut reader: R,
) -> impl Iterator<Item = Settled<String>> {
    let mut done = false;
    let mut number = 0usize;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let mut line = Vec::new();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => {
                done = true;
                None
            }
            Ok(_) => {
                number += 1;
                line.truncate(crate::io::without_terminator(&line).len());
                let subject = Utf8Subject::Line(number.into());
                Some(decode_utf8_strict(line, name, subject))
            }
            Err(e) => {
                done = true;
                let stdin = IoSubject::Stream(StandardStream::Stdin);
                Some(Err(read_failure(e, stdin, name)))
            }
        }
    })
}

/// [`read_lines`] over the shell's stdin, through [`stdin_reader`].
///
/// # Errors
/// Returns `Err` if stdin cannot be resolved; each item, if its read fails or
/// is stopped, or the line is not UTF-8.
pub(crate) fn stdin_lines(
    name: &'static str,
    shell: &Shell,
) -> Settled<impl Iterator<Item = Settled<String>> + use<>> {
    Ok(read_lines(name, stdin_reader(name, shell)?))
}

/// [`read_lines`]' lines as a list of Strings.
///
/// # Errors
/// The first line that fails.
pub(crate) fn line_list(lines: impl Iterator<Item = Settled<String>>) -> Settled<Value> {
    // `imbl` stops at the first `None`; asked again after an error, `lines` may read on.
    let lines = lines
        .map(|line| line.map(Value::string))
        .collect::<Settled<imbl::Vector<_>>>()?;
    Ok(Value::from_vec(lines))
}

/// Classify the regex compiler's refusal before rendering it.
pub fn regex_failure(pattern: &str, error: &regex::Error) -> RegexFailure {
    RegexFailure {
        pattern: pattern.into(),
        cause: match error {
            regex::Error::Syntax(detail) => RegexCause::Syntax(detail.clone()),
            regex::Error::CompiledTooBig(limit) => RegexCause::CompiledTooBig((*limit).into()),
            other => RegexCause::Unclassified(other.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::Reason;
    use crate::io::SourceReader;
    use crate::shell::runtime::Break;
    use std::io::Read;
    use std::sync::Arc;

    /// A tool's command reads `Empty`, so it never steals the terminal; at a
    /// terminal the builtin itself refuses.
    #[test]
    fn stdin_is_eof_when_empty_and_refused_at_a_terminal() {
        let mut shell = crate::test_helper::core_shell();
        for (source, held) in [
            (Source::Empty, ""),
            (
                Source::Reader(Arc::new(
                    SourceReader::from_bytes(b"bytes".to_vec()).unwrap(),
                )),
                "bytes",
            ),
        ] {
            shell.control_mut().io_mut().stdin = source;
            let mut text = String::new();
            stdin_reader("test", &shell)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, held);
        }
        shell.control_mut().io_mut().stdin = Source::Terminal;
        let Err(Break::Error(refused)) = stdin_reader("test", &shell) else {
            panic!("a terminal is refused")
        };
        let why = Reason::State(Box::new(StateFailure::NoByteInput("test".into())));
        assert_eq!(refused.reason, why);
    }

    #[test]
    fn a_failed_read_names_its_stream_and_its_caller() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::PermissionDenied.into())
            }
        }
        let read = read_lines("from-lines", std::io::BufReader::new(Failing)).next();
        let Some(Err(Break::Error(error))) = read else {
            panic!("a failed read is an error")
        };
        let expected = Error::io(
            IoOperation::Read,
            IoSubject::Stream(StandardStream::Stdin),
            &std::io::ErrorKind::PermissionDenied.into(),
        );
        assert_eq!(error.context(), Some("from-lines"));
        assert_eq!(error.reason, expected.reason);
    }

    #[test]
    fn a_line_that_fails_ends_the_reading() {
        struct Unread;
        impl Read for Unread {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                panic!("read after the line that failed")
            }
        }
        let input = (&b"one\n\xff\n"[..]).chain(Unread);
        let lines = read_lines("from-lines", std::io::BufReader::new(input));
        assert!(matches!(line_list(lines), Err(Break::Error(_))));
    }
}
