//! Byte-channel `from-*` and `to-*` builtins.

use crate::error::Error;
use crate::fact::{
    CodecFailure, DecodeCause, InvalidCause, InvalidFailure, IoSubject, JsonPointerCause,
    JsonValueFailure, StandardStream, Utf8Subject, ValueShape,
};
use crate::shell::runtime::{
    MapRef, Mooring, Settled, Shell, Value, View, decode_utf8_strict, pointer_token,
};

use crate::data::FOValue;
use crate::data::json::write::JsonDialect;
use crate::data::json::{self, JsonDocument, JsonRef, user};
use crate::syntax::Name;
use crate::ty::Site;
use serde_json::ser::CompactFormatter;

use super::util::{as_byte_list, line_list, read_failure};

fn read_stdin_bytes(name: &str, shell: &Shell) -> Settled<Vec<u8>> {
    use std::io::Read;

    let mut bytes = Vec::new();
    super::util::stdin_reader(name, shell)?
        .read_to_end(&mut bytes)
        .map_err(|e| read_failure(e, IoSubject::Stream(StandardStream::Stdin), name))?;
    Ok(bytes)
}

fn read_stdin_text(name: &str, shell: &Shell) -> Settled<String> {
    decode_utf8_strict(read_stdin_bytes(name, shell)?, name, Utf8Subject::Input)
}

pub(super) fn builtin_from_bytes(_args: &[Value], shell: &Shell) -> Settled<Value> {
    Ok(Value::bytes(read_stdin_bytes("from-bytes", shell)?))
}

pub(super) fn builtin_from_string(_args: &[Value], shell: &Shell) -> Settled<Value> {
    Ok(Value::string(read_stdin_text("from-string", shell)?))
}

pub(super) fn builtin_from_line(_args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut text = read_stdin_text("from-line", shell)?;
    text.truncate(crate::io::without_terminator(text.as_bytes()).len());
    Ok(Value::string(text))
}

pub(super) fn builtin_from_lines(_args: &[Value], shell: &Shell) -> Settled<Value> {
    line_list(super::util::stdin_lines("from-lines", shell)?)
}

pub(super) fn builtin_bytes_to_string(args: &[Value]) -> Settled<Value> {
    let bytes = args[0].as_bytes("bytes-to-string")?;
    let text = std::str::from_utf8(bytes).map_err(|cause| {
        Error::invalid(
            "bytes-to-string",
            CodecFailure::Utf8 {
                subject: Utf8Subject::Input,
                cause: cause.into(),
            },
        )
    })?;
    Ok(Value::string(text))
}

pub(crate) fn builtin_from_json(
    _args: &[Value],
    site: &Site,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    json_at("from-json", &[], site, shell)
}

/// The member or element `token` names under `json`, an object member by exact
/// key, the last of a repeated one, and an array element by canonical decimal
/// (RFC 6901).
fn step<'d, 'a>(
    json: JsonRef<'d, 'a>,
    token: &str,
    at: &str,
) -> Result<JsonRef<'d, 'a>, CodecFailure> {
    let cause = if let Some(members) = json.members() {
        let mut keys = std::collections::BTreeSet::new();
        let mut member = None;
        for (key, value) in members {
            if key == token {
                member = Some(value);
            }
            keys.insert(key);
        }
        if let Some(value) = member {
            return Ok(value);
        }
        JsonPointerCause::MissingMember(keys.into_iter().map(String::from).collect())
    } else if let Some(mut items) = json.items() {
        let len = items.len();
        if let Some(value) = token
            .parse::<usize>()
            .ok()
            .filter(|index| index.to_string() == token)
            .and_then(|index| items.nth(index))
        {
            return Ok(value);
        }
        JsonPointerCause::NoElement(len.into())
    } else {
        JsonPointerCause::Scalar(json.shape())
    };
    Err(CodecFailure::JsonPointer {
        at: at.into(),
        token: token.into(),
        cause,
    })
}

/// `from-json-at` takes unescaped RFC 6901 reference tokens.
pub(crate) fn builtin_from_json_at(
    args: &[Value],
    site: &Site,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    const NAME: &str = "from-json-at";
    let tokens = args[0].as_list(NAME)?;
    let tokens = tokens.iter().map(|token| token.as_str(NAME));
    json_at(NAME, &tokens.collect::<Result<Vec<_>, _>>()?, site, shell)
}

/// The value that `tokens` lead to in the document on stdin.
fn json_at(name: &str, tokens: &[&str], site: &Site, shell: &Shell) -> Settled<Value> {
    let refused = |cause| Error::invalid(name, CodecFailure::Json(cause));
    let text = read_stdin_text(name, shell)?;
    let document =
        JsonDocument::parse(text.as_bytes()).map_err(|e| refused(JsonValueFailure::Syntax(e)))?;
    let (mut leaf, mut at) = (document.root(), String::new());
    for token in tokens {
        leaf = step(leaf, token, &at).map_err(|why| Error::invalid(name, why))?;
        at.push('/');
        at.push_str(&pointer_token(token));
    }
    let value = user::read_as::<Value>(leaf).map_err(|e| refused(JsonValueFailure::Number(e)))?;
    site.admitted(name, value, shell)
}

/// Parse each nonblank input line as a JSON document.
pub(crate) fn builtin_from_jsonl(
    _args: &[Value],
    site: &Site,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let mut records = imbl::Vector::new();
    for (index, line) in super::util::stdin_lines("from-jsonl", shell)?.enumerate() {
        let line = line?;
        // JSON's whitespace, less the LF no line holds.
        if line.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r')) {
            continue;
        }
        let n = index + 1;
        let failure = |cause| {
            Error::invalid(
                "from-jsonl",
                CodecFailure::JsonLine {
                    line: n.into(),
                    cause,
                },
            )
        };
        let document = JsonDocument::parse(line.as_bytes())
            .map_err(|error| failure(JsonValueFailure::Syntax(error)))?;
        let value = user::read_as::<Value>(document.root())
            .map_err(|error| failure(JsonValueFailure::Number(error)))?;
        records.push_back(value);
    }
    site.admitted("from-jsonl", Value::from_vec(records), shell)
}

/// CSV cells stay text; the site checks each row's required shape.
pub(super) fn builtin_from_csv(
    _args: &[Value],
    site: &Site,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let text = read_stdin_text("from-csv", shell)?;
    let mut records = csv_records(&text)
        .map_err(|e| Error::invalid("from-csv", e))?
        .into_iter();
    let headers = records.next().map_or_else(Vec::new, |(_, cells)| {
        cells.into_iter().map(Name::from).collect()
    });
    distinct_columns("from-csv", &headers)?;
    let rows = records
        .map(|(line, cells)| {
            if cells.len() != headers.len() {
                let ragged = CodecFailure::CsvRagged {
                    line: line.into(),
                    expected: headers.len().into(),
                    got: cells.len().into(),
                };
                return Err(Error::invalid("from-csv", ragged));
            }
            let cells = cells.into_iter().map(Value::string);
            Ok(Value::from_map(
                headers.iter().cloned().zip(cells).collect(),
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let columns = Value::list(headers.into_iter().map(Value::string).collect());
    let table = Value::map([
        ("columns".to_owned(), columns),
        ("rows".to_owned(), Value::list(rows)),
    ]);
    site.admitted("from-csv", table, shell)
}

fn distinct_columns(operation: &str, columns: &[impl AsRef<str>]) -> Result<(), Error> {
    let mut seen = std::collections::HashSet::with_capacity(columns.len());
    match columns.iter().map(AsRef::as_ref).find(|c| !seen.insert(*c)) {
        Some(c) => Err(Error::invalid(
            operation,
            CodecFailure::CsvDuplicateHeader(c.into()),
        )),
        None => Ok(()),
    }
}

/// The records of `text`, each with the line it begins on. A record ends at LF, CRLF or CR, a blank
/// line is none, and a BOM before the first is dropped.
fn csv_records(text: &str) -> Result<Vec<(usize, Vec<String>)>, CodecFailure> {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut line = 1;
    let mut records = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = after_line_end(rest) {
            (rest, line) = (after, line + 1);
            continue;
        }
        let start = line;
        let mut cells = Vec::new();
        loop {
            let cell;
            (cell, rest) = if let Some(quoted) = rest.strip_prefix('"') {
                quoted_cell(quoted)
                    .ok_or_else(|| CodecFailure::CsvUnclosedQuote { line: line.into() })?
            } else {
                let end = rest.find([',', '"', '\r', '\n']).unwrap_or(rest.len());
                (rest[..end].to_owned(), &rest[end..])
            };
            line += cell.matches(['\r', '\n']).count() - cell.matches("\r\n").count();
            cells.push(cell);
            let Some(after) = rest.strip_prefix(',') else {
                break;
            };
            rest = after;
        }
        records.push((start, cells));
        if !rest.is_empty() {
            rest =
                after_line_end(rest).ok_or_else(|| CodecFailure::CsvQuote { line: line.into() })?;
            line += 1;
        }
    }
    Ok(records)
}

fn after_line_end(text: &str) -> Option<&str> {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix(['\r', '\n']))
}

/// The cell whose opening quote precedes `rest`, and what follows its closing one.
fn quoted_cell(mut rest: &str) -> Option<(String, &str)> {
    let mut cell = String::new();
    loop {
        let (text, after) = rest.split_once('"')?;
        cell.push_str(text);
        let Some(after) = after.strip_prefix('"') else {
            return Some((cell, after));
        };
        cell.push('"');
        rest = after;
    }
}

/// One record and its LF, each cell quoted where [`csv_records`] would otherwise not read it back.
fn csv_line(cells: &[impl AsRef<str>]) -> String {
    let quoted = |cell: &str| {
        let blank = cell.is_empty() && cells.len() == 1;
        if blank || cell.contains([',', '"', '\r', '\n', '\u{feff}']) {
            format!("\"{}\"", cell.replace('"', "\"\""))
        } else {
            cell.to_owned()
        }
    };
    let cells: Vec<_> = cells.iter().map(|cell| quoted(cell.as_ref())).collect();
    cells.join(",") + "\n"
}

/// Records and maps share the key-ordered runtime carrier.
pub(super) fn builtin_to_csv(args: &[Value], shell: &Shell) -> Settled<Value> {
    let columns = args[0]
        .as_list("to-csv")?
        .iter()
        .map(|column| column.as_str("to-csv"))
        .collect::<Result<Vec<_>, _>>()?;
    let rows = args[1].as_list("to-csv")?;
    distinct_columns("to-csv", &columns)?;
    if columns.is_empty() {
        return match rows.iter().next() {
            Some(_) => Err(Error::invalid("to-csv", CodecFailure::CsvNoColumns).into()),
            None => Ok(Value::UNIT),
        };
    }
    let mut text = csv_line(&columns);
    for (i, row) in rows.iter().enumerate() {
        let map = csv_row(row)?;
        let cells = columns
            .iter()
            .map(|&column| match map.get(column) {
                Some(value) => csv_cell(value, i, column),
                None => Err(Error::invalid(
                    "to-csv",
                    CodecFailure::CsvMissingColumn {
                        row: i.into(),
                        column: column.into(),
                    },
                )
                .into()),
            })
            .collect::<Settled<Vec<_>>>()?;
        text.push_str(&csv_line(&cells));
    }
    write_encoded(text.as_bytes(), shell)
}

/// The scheme of `to-csv` leaves open what a row is.
fn csv_row(row: &Value) -> Result<MapRef<'_>, Error> {
    let View::Map(cells) = row.view() else {
        let cause = DecodeCause::Shape {
            expected: ValueShape::Map.into(),
            found: row.found(),
        };
        return Err(Error::invalid("to-csv", cause));
    };
    Ok(cells)
}

fn csv_cell(value: &Value, row: usize, key: &str) -> Settled<String> {
    if let Some(text) = value.scalar_text() {
        return Ok(text);
    }
    Err(Error::invalid(
        "to-csv",
        CodecFailure::CsvCell {
            row: row.into(),
            key: key.into(),
            found: value.shape(),
        },
    )
    .into())
}

fn write_encoded(bytes: &[u8], shell: &Shell) -> Settled<Value> {
    shell.write_stdout(bytes)?;
    Ok(Value::UNIT)
}

pub(super) fn builtin_to_bytes(args: &[Value], shell: &Shell) -> Settled<Value> {
    let bs = args[0].as_bytes("to-bytes")?;
    write_encoded(bs, shell)
}

pub(super) fn builtin_ints_to_bytes(args: &[Value], shell: &Shell) -> Settled<Value> {
    let bs = as_byte_list(&args[0], "ints-to-bytes")?;
    write_encoded(&bs, shell)
}

pub(super) fn builtin_to_string(args: &[Value], shell: &Shell) -> Settled<Value> {
    write_encoded(args[0].to_string().as_bytes(), shell)
}

pub(super) fn builtin_to_line(args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut s = args[0].to_string();
    s.push('\n');
    write_encoded(s.as_bytes(), shell)
}

/// `echo` writes rendered arguments separated by spaces, followed by LF.
pub(super) fn builtin_echo(
    args: &[Value],
    _mooring: &crate::shell::runtime::Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let mut s = Value::render_argv(args).join(" ");
    s.push('\n');
    write_encoded(s.as_bytes(), shell)
}

pub(super) fn builtin_to_lines(args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut text = String::new();
    for item in args[0].as_list("to-lines")?.iter() {
        text.push_str(&item.to_string());
        text.push('\n');
    }
    write_encoded(text.as_bytes(), shell)
}

/// Encode `v` as JSON. Bytes are an array of integers.
///
/// # Errors
/// If `v` or anything nested within it is a block or handle.
fn value_to_json(v: &Value) -> Result<String, CodecFailure> {
    FOValue::try_from(v)
        .map(|fo| json::write(&fo, CompactFormatter, JsonDialect::Codec))
        .map_err(CodecFailure::NotJson)
}

pub(super) fn builtin_to_json(args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut json = value_to_json(&args[0]).map_err(|e| Error::invalid("to-json", e))?;
    json.push('\n');
    write_encoded(json.as_bytes(), shell)
}

/// JSON Lines: each element's compact JSON, so free of LF, then a `\n`.  Every element encodes before any byte is written.
pub(super) fn builtin_to_jsonl(args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut text = String::new();
    for (i, item) in args[0].as_list("to-jsonl")?.iter().enumerate() {
        let json = value_to_json(item).map_err(|e| {
            Error::new(
                InvalidFailure::new("to-jsonl".into(), InvalidCause::Codec(e)).index(i.into()),
            )
        })?;
        text.push_str(&json);
        text.push('\n');
    }
    write_encoded(text.as_bytes(), shell)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{NotData, Opaque};
    use crate::fact::JsonShape;
    use crate::fact::Reason;
    use crate::io::{Source, SourceReader};
    use crate::shell::runtime::{Break, Env, block_over};
    use crate::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};
    use crate::ty::Ty;
    use std::sync::Arc;

    fn input(bytes: &[u8]) -> Shell {
        let mut shell = crate::test_helper::core_shell();
        shell.control_mut().io_mut().stdin =
            Source::Reader(Arc::new(SourceReader::from_bytes(bytes.to_vec()).unwrap()));
        shell
    }

    fn unit_site() -> Site {
        let mut u = crate::typecheck::Unifier::new();
        let id = u.embed_ty(&Ty::unit());
        u.snapshot_site(id)
    }

    fn failure(result: Settled<Value>) -> InvalidFailure {
        match result {
            Err(Break::Error(Error {
                reason: Reason::Invalid(failure),
                ..
            })) => *failure,
            other => panic!("expected invalid input, got {other:?}"),
        }
    }

    /// Of a repeated member the last is named, and an element only by its
    /// canonical decimal.
    #[test]
    fn a_pointer_token_names_one_member_or_element() {
        let document = JsonDocument::parse(br#"{"a": [1], "b": true, "a": [1, 2]}"#).unwrap();
        let root = document.root();
        let a = step(root, "a", "").unwrap();
        assert_eq!(a.source(), b"[1, 2]");
        assert_eq!(step(a, "1", "/a").unwrap().source(), b"2");
        let b = step(root, "b", "").unwrap();
        let keys = vec!["a".into(), "b".into()];
        for (json, token, expected) in [
            (root, "z", JsonPointerCause::MissingMember(keys)),
            (a, "2", JsonPointerCause::NoElement(2usize.into())),
            (a, "01", JsonPointerCause::NoElement(2usize.into())),
            (a, "-", JsonPointerCause::NoElement(2usize.into())),
            (b, "a", JsonPointerCause::Scalar(JsonShape::Bool)),
        ] {
            let Err(CodecFailure::JsonPointer { cause, .. }) = step(json, token, "") else {
                panic!("`{token}` must name nothing")
            };
            assert_eq!(cause, expected, "{token}");
        }
    }

    #[test]
    fn json_of_any_depth_is_written_and_read() {
        on_a_small_stack(|| {
            let text = "[".repeat(DEPTH) + &"]".repeat(DEPTH);
            let json = value_to_json(&Value::from(deep_list(DEPTH))).unwrap();
            assert!(json == text, "a deep list is written as nested arrays");
            let mut shell = input(text.as_bytes());
            let read = builtin_from_json(&[], &unit_site(), &Mooring::adrift(), &mut shell);
            assert!(matches!(
                failure(read).detail.cause,
                InvalidCause::Admission(_)
            ));
        });
    }

    #[test]
    fn to_jsonl_names_the_element_that_is_no_data() {
        let block = block_over(&Env::EMPTY);
        let rows = [Value::list(vec![Value::int(1), block])];
        let refused = failure(builtin_to_jsonl(&rows, &input(b"")));
        let cause = CodecFailure::NotJson(NotData {
            leaf: Opaque::Block,
            nested: false,
        });
        assert_eq!(
            refused,
            failure(Err(Error::new(
                InvalidFailure::new("to-jsonl".into(), InvalidCause::Codec(cause))
                    .index(1usize.into()),
            )
            .into()))
        );
    }

    #[test]
    fn bytes_to_string_refuses_invalid_utf8_where_it_starts() {
        let decode = |bytes: &[u8]| builtin_bytes_to_string(&[Value::bytes(bytes.to_vec())]);
        assert_eq!(decode("é".as_bytes()).unwrap(), Value::string("é"));
        let refused = failure(decode(b"a\xff"));
        assert_eq!(
            refused.advice(),
            ["`str $bytes` replaces invalid UTF-8 with \u{fffd}"]
        );
        assert!(matches!(
            refused.detail.cause,
            InvalidCause::Codec(CodecFailure::Utf8 { cause, .. }) if cause.valid_up_to == 1usize.into()
        ));
    }

    /// A read cut short by a cancel is that stop, never a failure to decode
    /// the part that was read. The write end stays open, so only the cancel
    /// can end the read.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_read_is_a_stop_and_not_a_decode_failure() {
        use crate::process::{CancelCause, Scope, SessionScope};
        use crate::shell::runtime::{Escape, Stop};
        use std::io::Write as _;
        type Decoder = fn(&mut Shell) -> Settled<Value>;
        let decoders: [(&[u8], Decoder); 5] = [
            (b"x", |shell| builtin_from_bytes(&[], shell)),
            (b"one\ntwo", |shell| builtin_from_lines(&[], shell)),
            (b"{", |shell| {
                builtin_from_json(&[], &unit_site(), &Mooring::adrift(), shell)
            }),
            (b"1\n{", |shell| {
                builtin_from_jsonl(&[], &unit_site(), &Mooring::adrift(), shell)
            }),
            (b"a,b\n1", |shell| {
                builtin_from_csv(&[], &unit_site(), &Mooring::adrift(), shell)
            }),
        ];
        for (index, (written, decode)) in decoders.into_iter().enumerate() {
            for before in [true, false] {
                let (read, mut write) = crate::process::cloexec_pipe().unwrap();
                write.write_all(written).unwrap();
                let mut shell = crate::test_helper::core_shell();
                shell.control_mut().io_mut().stdin =
                    Source::Reader(Arc::new(SourceReader::pipe(read)));
                let scope = SessionScope::default().child();
                shell.control_mut().scope = Scope::clone(&scope);
                let stopped = std::thread::scope(|threads| {
                    let scope = &scope;
                    let cancel = move || scope.cancel(CancelCause::Interrupted);
                    if before {
                        cancel();
                    } else {
                        threads.spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            cancel();
                        });
                    }
                    decode(&mut shell)
                });
                assert!(
                    matches!(
                        &stopped,
                        Err(Break::Escape(Escape::Stopped(Stop { cause: CancelCause::Interrupted, owner: Some(id), .. })))
                            if *id == scope.id()
                    ),
                    "{index}, before={before}: {stopped:?}"
                );
            }
        }
    }
}
