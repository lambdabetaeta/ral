//! Byte-channel `from-*` and `to-*` builtins.

use crate::error::Error;
use crate::fact::{
    CodecFailure, CountRule, CsvPosition, CsvReadFailure, DecodeCause, Expected, InvalidCause,
    InvalidFailure, IoOperation, IoSubject, JsonPointerCause, JsonValueFailure, Reason,
    StandardStream, Utf8Failure, Utf8Subject, ValueShape,
};
use crate::shell::runtime::{
    Mooring, Settled, Shell, Value, View, decode_utf8_strict, pointer_token,
};

use crate::data::FOValue;
use crate::data::json::write::JsonDialect;
use crate::data::json::{self, JsonDocument, JsonRef, user};
use crate::ty::Site;
use serde_json::ser::CompactFormatter;
use std::sync::Arc;

use super::util::{as_byte_list, lossy_line_list};

fn read_stdin_bytes(name: &str, shell: &Shell) -> Settled<Vec<u8>> {
    use std::io::Read;

    let mut bytes = Vec::new();
    super::util::stdin_reader(name, shell)?
        .read_to_end(&mut bytes)
        .map_err(|e| {
            Error::io(
                IoOperation::Read,
                IoSubject::Stream(StandardStream::Stdin),
                &e,
            )
            .with_context(name)
        })?;
    shell.poll()?;
    Ok(bytes)
}

fn read_stdin_text(name: &str, shell: &Shell) -> Settled<String> {
    decode_utf8_strict(read_stdin_bytes(name, shell)?, name, Utf8Subject::Input)
}

/// Channel bytes for a `from-X` decoder.  The typechecker rejects a written
/// argument outright, so this guard is for spread calls, whose arity it
/// cannot see ([`crate::ir::argv_positional`] gives up on them).
fn no_arguments(args: &[Value], name: &str) -> Settled<()> {
    if args.is_empty() {
        return Ok(());
    }
    Err(Error::invalid(
        name,
        InvalidCause::Arity {
            expected: CountRule::Exactly(0usize.into()),
            got: args.len().into(),
        },
    )
    .into())
}

fn input_bytes(args: &[Value], name: &str, shell: &Shell) -> Settled<Vec<u8>> {
    no_arguments(args, name)?;
    read_stdin_bytes(name, shell)
}

/// Channel text for a `from-X` decoder that needs real UTF-8: the same
/// refusal, and the same way out of it, for every one of them.
fn input_text(args: &[Value], name: &str, shell: &Shell) -> Settled<String> {
    no_arguments(args, name)?;
    read_stdin_text(name, shell)
}

pub(super) fn builtin_from_bytes(args: &[Value], shell: &Shell) -> Settled<Value> {
    Ok(Value::bytes(input_bytes(args, "from-bytes", shell)?))
}

pub(super) fn builtin_from_string(args: &[Value], shell: &Shell) -> Settled<Value> {
    Ok(Value::string(input_text(args, "from-string", shell)?))
}

pub(super) fn builtin_from_line(args: &[Value], shell: &Shell) -> Settled<Value> {
    let mut text = input_text(args, "from-line", shell)?;
    text.truncate(crate::io::without_terminator(text.as_bytes()).len());
    Ok(Value::string(text))
}

pub(super) fn builtin_from_lines(args: &[Value], shell: &Shell) -> Settled<Value> {
    no_arguments(args, "from-lines")?;
    lossy_line_list(super::util::stdin_lines("from-lines", shell)?)
}

pub(super) fn builtin_bytes_to_string(args: &[Value]) -> Settled<Value> {
    let bytes = args[0].as_bytes("bytes-to-string")?;
    let text = std::str::from_utf8(bytes).map_err(|cause| {
        codec(
            "bytes-to-string",
            CodecFailure::Utf8 {
                subject: Utf8Subject::Input,
                cause: Utf8Failure {
                    valid_up_to: cause.valid_up_to().into(),
                    error_len: cause.error_len().map(Into::into),
                },
            },
        )
    })?;
    Ok(Value::string(text))
}

pub(crate) fn builtin_from_json(
    args: &[Value],
    site: &Arc<Site>,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let text = input_text(args, "from-json", shell)?;
    let document = JsonDocument::parse(text.as_bytes())
        .map_err(|e| codec("from-json", CodecFailure::Json(JsonValueFailure::Syntax(e))))?;
    let value = user::read(document.root())
        .map_err(|e| codec("from-json", CodecFailure::Json(JsonValueFailure::Number(e))))?;
    site.admitted("from-json", Value::from(value), shell)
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
    site: &Arc<Site>,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    const NAME: &str = "from-json-at";
    let tokens: Vec<String> = args[0]
        .as_list(NAME)?
        .iter()
        .enumerate()
        .map(|(index, token)| match token.view() {
            View::String(s) => Ok(s.to_string()),
            _ => Err(Error::new(Reason::Invalid(Box::new(
                InvalidFailure::new(
                    NAME.into(),
                    DecodeCause::Shape {
                        expected: Expected::Shape(ValueShape::String),
                        found: token.found(),
                    },
                )
                .index(index.into())
                .index(0usize.into()),
            )))),
        })
        .collect::<Result<_, _>>()?;
    let text = read_stdin_text(NAME, shell)?;
    let document = JsonDocument::parse(text.as_bytes())
        .map_err(|e| codec(NAME, CodecFailure::Json(JsonValueFailure::Syntax(e))))?;
    let mut leaf = document.root();
    let mut at = String::new();
    for token in &tokens {
        leaf = step(leaf, token, &at).map_err(|why| codec(NAME, why))?;
        at.push('/');
        at.push_str(&pointer_token(token));
    }
    let value = user::read(leaf)
        .map_err(|e| codec(NAME, CodecFailure::Json(JsonValueFailure::Number(e))))?;
    site.admitted(NAME, Value::from(value), shell)
}

/// Parse each nonblank input line as a JSON document.
pub(crate) fn builtin_from_jsonl(
    args: &[Value],
    site: &Arc<Site>,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    no_arguments(args, "from-jsonl")?;
    let mut records = Vec::new();
    for (index, line) in super::util::stdin_lines("from-jsonl", shell)?.enumerate() {
        let line = line?;
        // JSON's whitespace, less the LF no line holds.
        if line.iter().all(|b| matches!(b, b' ' | b'\t' | b'\r')) {
            continue;
        }
        let n = index + 1;
        let failure = |cause| {
            codec(
                "from-jsonl",
                CodecFailure::JsonLine {
                    line: n.into(),
                    cause,
                },
            )
        };
        let document =
            JsonDocument::parse(&line).map_err(|error| failure(JsonValueFailure::Syntax(error)))?;
        let value = user::read(document.root())
            .map_err(|error| failure(JsonValueFailure::Number(error)))?;
        records.push(Value::from(value));
    }
    site.admitted("from-jsonl", Value::list(records), shell)
}

fn codec(operation: &str, cause: CodecFailure) -> Error {
    Error::invalid(operation, InvalidCause::Codec(cause))
}

/// CSV cells stay text; the site checks each row's required shape.
pub(super) fn builtin_from_csv(
    args: &[Value],
    site: &Arc<Site>,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let bytes = input_bytes(args, "from-csv", shell)?;
    let mut rdr = csv::Reader::from_reader(bytes.as_slice());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| codec("from-csv", CodecFailure::CsvRead(csv_failure(&e))))?
        .iter()
        .map(str::to_owned)
        .collect();
    let mut seen = std::collections::HashSet::with_capacity(headers.len());
    for h in &headers {
        if !seen.insert(h) {
            return Err(codec("from-csv", CodecFailure::CsvDuplicateHeader(h.clone())).into());
        }
    }
    let mut rows = Vec::new();
    for record in rdr.records() {
        let record =
            record.map_err(|e| codec("from-csv", CodecFailure::CsvRead(csv_failure(&e))))?;
        // The reader refuses a ragged record, so the zip drops nothing.
        let fields = headers
            .iter()
            .cloned()
            .zip(record.iter().map(Value::string));
        rows.push(Value::map(fields));
    }
    site.admitted("from-csv", Value::list(rows), shell)
}

fn csv_position(position: &csv::Position) -> CsvPosition {
    CsvPosition {
        byte: position.byte().into(),
        line: position.line().into(),
        record: position.record().into(),
    }
}

fn csv_failure(error: &csv::Error) -> CsvReadFailure {
    match error.kind() {
        csv::ErrorKind::Io(error) => CsvReadFailure::Io(crate::io::failure(error)),
        csv::ErrorKind::Utf8 { pos, err } => CsvReadFailure::Utf8 {
            position: pos.as_ref().map(csv_position),
            field: err.field().into(),
            valid_up_to: err.valid_up_to().into(),
        },
        csv::ErrorKind::UnequalLengths {
            pos,
            expected_len,
            len,
        } => CsvReadFailure::UnequalLengths {
            position: pos.as_ref().map(csv_position),
            expected: (*expected_len).into(),
            got: (*len).into(),
        },
        _ => CsvReadFailure::Unclassified(error.to_string()),
    }
}

/// Records and maps share the key-ordered runtime carrier.
pub(super) fn builtin_to_csv(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let rows = args[0].as_list("to-csv")?;
    let mut wtr = csv::Writer::from_writer(Vec::new());
    if let Some(first) = rows.iter().next() {
        let header = first.as_map("to-csv")?;
        if header.is_empty() {
            return Err(codec("to-csv", CodecFailure::CsvNoColumns).into());
        }
        wtr.write_record(header.keys())
            .map_err(|e| codec("to-csv", CodecFailure::CsvRead(csv_failure(&e))))?;
        for (i, row) in rows.iter().enumerate() {
            let map = row.as_map("to-csv")?;
            let stray = header
                .keys()
                .chain(map.keys())
                .find(|k| header.contains_key(k) != map.contains_key(k));
            if let Some(key) = stray {
                let (has, lacks) = if map.contains_key(key) {
                    (i, 0)
                } else {
                    (0, i)
                };
                return Err(codec(
                    "to-csv",
                    CodecFailure::CsvKeys {
                        has_row: has.into(),
                        lacks_row: lacks.into(),
                        key: key.into(),
                    },
                )
                .into());
            }
            let cells = map
                .iter()
                .map(|(key, value)| csv_cell(value, i, key))
                .collect::<Settled<Vec<_>>>()?;
            wtr.write_record(cells)
                .map_err(|e| codec("to-csv", CodecFailure::CsvRead(csv_failure(&e))))?;
        }
    }
    let bytes = wtr.into_inner().map_err(|e| {
        codec(
            "to-csv",
            CodecFailure::CsvFinalize(crate::io::failure(e.error())),
        )
    })?;
    write_encoded(&bytes, shell)
}

fn csv_cell(value: &Value, row: usize, key: &str) -> Settled<String> {
    if let Some(text) = value.scalar_text() {
        return Ok(text);
    }
    Err(codec(
        "to-csv",
        CodecFailure::CsvCell {
            row: row.into(),
            key: key.into(),
            found: value.shape(),
        },
    )
    .into())
}

fn write_encoded(bytes: &[u8], shell: &mut Shell) -> Settled<Value> {
    shell.write_stdout(bytes)?;
    Ok(Value::UNIT)
}

pub(super) fn builtin_to_bytes(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let bs = args[0].as_bytes("to-bytes")?;
    write_encoded(bs, shell)
}

pub(super) fn builtin_ints_to_bytes(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let bs = as_byte_list(&args[0], "ints-to-bytes")?;
    write_encoded(&bs, shell)
}

pub(super) fn builtin_to_string(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    write_encoded(args[0].to_string().as_bytes(), shell)
}

pub(super) fn builtin_to_line(args: &[Value], shell: &mut Shell) -> Settled<Value> {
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
    if let Some(index) = args.iter().position(|arg| matches!(arg.view(), View::Unit)) {
        return Err(Error::new(Reason::Invalid(Box::new(
            InvalidFailure::new("echo".into(), InvalidCause::EchoUnit).index(index.into()),
        )))
        .into());
    }
    let mut s = Value::render_argv(args).join(" ");
    s.push('\n');
    write_encoded(s.as_bytes(), shell)
}

pub(super) fn builtin_to_lines(args: &[Value], shell: &mut Shell) -> Settled<Value> {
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

pub(super) fn builtin_to_json(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let json = value_to_json(&args[0]).map_err(|e| codec("to-json", e))?;
    write_encoded(json.as_bytes(), shell)
}

/// JSON Lines: each element as `to-json` writes it, compact and so free of
/// LF, then a `\n`.  Every element encodes before any byte is written.
pub(super) fn builtin_to_jsonl(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let mut text = String::new();
    for (i, item) in args[0].as_list("to-jsonl")?.iter().enumerate() {
        let json = value_to_json(item).map_err(|e| {
            Error::new(Reason::Invalid(Box::new(
                InvalidFailure::new("to-jsonl".into(), InvalidCause::Codec(e)).index(i.into()),
            )))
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
    use crate::io::{Source, SourceReader};
    use crate::shell::runtime::{Break, Env, block_over};
    use crate::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};
    use crate::ty::Ty;

    fn input(bytes: &[u8]) -> Shell {
        let mut shell = crate::test_helper::core_shell();
        shell.io.stdin = Source::Reader(SourceReader::from_bytes(bytes.to_vec()).unwrap());
        shell
    }

    fn unit_site() -> Arc<Site> {
        let mut u = crate::typecheck::Unifier::new();
        let id = u.embed_ty(&Ty::unit());
        Arc::new(u.snapshot_site(id, crate::ty::UnitId::fresh()))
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
        let refused = failure(builtin_to_jsonl(&rows, &mut input(b"")));
        let cause = CodecFailure::NotJson(NotData {
            leaf: Opaque::Block,
            nested: false,
        });
        assert_eq!(
            refused,
            failure(Err(Error::new(Reason::Invalid(Box::new(
                InvalidFailure::new("to-jsonl".into(), InvalidCause::Codec(cause))
                    .index(1usize.into()),
            )))
            .into()))
        );
    }

    #[test]
    fn csv_locates_a_cell_that_is_not_utf8() {
        let read = csv::Reader::from_reader(&b"a\n\xff\n"[..]).records().next();
        let failure = csv_failure(&read.unwrap().unwrap_err());
        assert!(matches!(
            failure,
            CsvReadFailure::Utf8 { field, valid_up_to, position: Some(_) }
                if field == 0usize.into() && valid_up_to == 0usize.into()
        ));
    }

    /// What a spread hides from the checker is refused at run time.
    #[test]
    fn a_decoder_refuses_an_argument_and_echo_a_unit() {
        let given = no_arguments(&[Value::UNIT], "from-string").map(|()| Value::UNIT);
        assert_eq!(
            failure(given).advice(),
            [
                "to decode a value in hand, pipe it through the matching encoder: `to-string $text | from-string`"
            ]
        );
        let args = [Value::string("x"), Value::UNIT];
        let refused = failure(builtin_echo(&args, &Mooring::adrift(), &mut input(b"")));
        assert_eq!(refused.describe(), "echo: element 1: cannot print Unit");
        assert_eq!(
            refused.advice(),
            [crate::ty::RefusedArg::Unit.remedy("echo")]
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
                shell.io.stdin = Source::Reader(SourceReader::pipe(read));
                let scope = SessionScope::default().child();
                shell.scope = Scope::clone(&scope);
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
