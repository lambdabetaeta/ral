//! Shared builtin argument, IO, and conversion helpers.

use crate::error::Error;
use crate::fact::{
    DecodeCause, Expected, InvalidCause, InvalidFailure, IoOperation, IoSubject, Number, Reason,
    RegexCause, RegexFailure, StandardStream, StateFailure, ValueShape,
};
use crate::io::Source;
use crate::process::Scope;
use crate::shell::runtime::{Settled, Shell, Value, View};

/// Decode a list of byte values, one `Int` per byte.
pub(crate) fn as_byte_list(val: &Value, ctx: &str) -> Settled<Vec<u8>> {
    let items = val.as_list(ctx)?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let cause = match item.view() {
                View::Int(n) => match u8::try_from(n) {
                    Ok(byte) => return Ok(byte),
                    Err(_) => InvalidCause::Range {
                        value: Number::Int(n),
                        minimum: Number::Int(0),
                        maximum: Number::Int(255),
                    },
                },
                _ => InvalidCause::Decode(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::Int),
                    found: item.found(),
                }),
            };
            Err(Error::new(Reason::Invalid(Box::new(
                InvalidFailure::new(ctx.into(), cause).index(index.into()),
            )))
            .into())
        })
        .collect()
}

/// Resolve stdin to its installed reader, EOF for `Empty`, or an error for a terminal.
pub(crate) fn stdin_reader(name: &str, shell: &Shell) -> Settled<Box<dyn std::io::BufRead>> {
    if matches!(shell.io.stdin, Source::Terminal) {
        return Err(Error::new(Reason::State(Box::new(StateFailure::NoByteInput(
            name.into(),
        ))))
        .into());
    }
    let Some(reader) = shell.io.stdin.reader().map_err(|e| {
        Error::io(
            IoOperation::Duplicate,
            IoSubject::Stream(StandardStream::Stdin),
            &e,
        )
    })?
    else {
        return Ok(Box::new(std::io::empty()));
    };
    // Re-scoped to the scope in focus, so a cleanup's reads are masked with it.
    let reader = reader.interruptible(shell.scope.clone());
    Ok(Box::new(std::io::BufReader::new(reader)))
}

fn read_lines_inner<R: std::io::BufRead>(
    name: &'static str,
    mut reader: R,
    scope: Option<Scope>,
) -> impl Iterator<Item = Settled<Vec<u8>>> {
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let mut line = Vec::new();
        match reader.read_until(b'\n', &mut line) {
            Ok(n) => {
                if let Some(Err(stop)) = scope.as_ref().map(Scope::poll) {
                    done = true;
                    return Some(Err(stop.into()));
                }
                if n == 0 {
                    done = true;
                    return None;
                }
                line.truncate(crate::io::without_terminator(&line).len());
                Some(Ok(line))
            }
            Err(e) => {
                done = true;
                Some(Err(Error::io(
                    IoOperation::Read,
                    IoSubject::Stream(StandardStream::Stdin),
                    &e,
                )
                .with_context(name)
                .into()))
            }
        }
    })
}

/// Read raw lines, removing terminators with [`crate::io::without_terminator`].
/// The final line need not be terminated.
pub(crate) fn read_lines<R: std::io::BufRead>(
    name: &'static str,
    reader: R,
) -> impl Iterator<Item = Settled<Vec<u8>>> {
    read_lines_inner(name, reader, None)
}

/// [`read_lines`] over the shell's stdin, through [`stdin_reader`], polling the
/// shell's scope. Cancellation yields an error.
///
/// # Errors
/// Returns `Err` if stdin cannot be resolved; each item, if its read fails or
/// the scope is cancelled.
pub(crate) fn stdin_lines(
    name: &'static str,
    shell: &Shell,
) -> Settled<impl Iterator<Item = Settled<Vec<u8>>> + use<>> {
    Ok(read_lines_inner(
        name,
        stdin_reader(name, shell)?,
        Some(shell.scope.clone()),
    ))
}

/// [`read_lines`]' lines as a list of Strings, each decoded lossily so a line
/// survives invalid bytes. UTF-8 sequences cannot span a line feed.
///
/// # Errors
/// The first failed read.
pub(crate) fn lossy_line_list(lines: impl Iterator<Item = Settled<Vec<u8>>>) -> Settled<Value> {
    let lines = lines
        .map(|line| {
            let line = String::from_utf8(line?)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
            Ok(Value::string(line))
        })
        .collect::<Settled<Vec<_>>>()?;
    Ok(Value::list(lines))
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
    use crate::io::SourceReader;
    use crate::shell::runtime::Break;
    use std::io::Read;

    /// A tool's command reads `Empty`, so it never steals the terminal; at a
    /// terminal the builtin itself refuses.
    #[test]
    fn stdin_is_eof_when_empty_and_refused_at_a_terminal() {
        let mut shell = crate::test_helper::core_shell();
        for (source, held) in [
            (Source::Empty, ""),
            (
                Source::Reader(SourceReader::from_bytes(b"bytes".to_vec()).unwrap()),
                "bytes",
            ),
        ] {
            shell.io.stdin = source;
            let mut text = String::new();
            stdin_reader("test", &shell)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, held);
        }
        shell.io.stdin = Source::Terminal;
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
}
