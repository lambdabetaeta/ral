//! Byte-channel codecs, one builtin per `from-X` / `to-X` rather than a
//! name-dispatched `codec <name>`: the typechecker then sees each one's real
//! return type, and a misspelling fails at command lookup.  Decoders are
//! nullary; where their bytes come from is [`super::util::stdin_reader`]'s
//! policy.
//!
//! The checker's own byte-to-text step is not here and is not a command: it is
//! [`crate::ir::Prim::Decode`], an operation whose meaning no session can
//! redefine.

use crate::error::Error;
use crate::fact::{
    ArityFailure, CodecFailure, CodecFailureCsvCell, CodecFailureCsvKeys, CodecFailureJsonLine,
    CodecFailureJsonPointer, CodecFailureNotJson, CodecFailureUtf8, CountRule, CsvPosition,
    CsvReadFailure, CsvReadFailureUnequalLengths, CsvReadFailureUtf8, Expected, InvalidCause,
    InvalidFailure, IoOperation, IoSubject, JsonPointerCause, JsonValueFailure, Reason,
    ShapeFailure, StandardStream, Utf8Failure, Utf8Subject, ValueShape,
};
use crate::shell::runtime::{
    Mooring, Settled, Shell, Value, View, decode_utf8_strict, invalid, pointer_token,
};

use crate::data::FOValue;
use crate::data::json::write::Spelling;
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
/// cannot see ([`crate::ir::Argv::positional`] gives up on them).
fn no_arguments(args: &[Value], name: &str) -> Settled<()> {
    if args.is_empty() {
        return Ok(());
    }
    Err(invalid(
        name,
        InvalidCause::Arity(ArityFailure {
            expected: CountRule::Exactly(0usize.into()),
            got: args.len().into(),
        }),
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
            CodecFailure::Utf8(CodecFailureUtf8 {
                subject: Utf8Subject::Input,
                cause: Utf8Failure {
                    valid_up_to: cause.valid_up_to().into(),
                    error_len: cause.error_len().map(Into::into),
                },
            }),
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
        .map_err(|e| codec("from-json", CodecFailure::JsonSyntax(e)))?;
    let value =
        user::read(document.root()).map_err(|e| codec("from-json", CodecFailure::JsonNumber(e)))?;
    site.admitted("from-json", Value::from(value), shell)
}

/// The member or element `token` names under `json`, an object member by exact
/// key, the last of a repeated one, and an array element by canonical decimal
/// (RFC 6901).
fn step<'d, 'a>(
    json: JsonRef<'d, 'a>,
    token: &str,
    at: &str,
) -> Result<JsonRef<'d, 'a>, CodecFailureJsonPointer> {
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
    Err(CodecFailureJsonPointer {
        at: at.into(),
        token: token.into(),
        cause,
    })
}

/// `from-json-at tokens`: decode, then read the value the RFC 6901 reference
/// tokens lead to.  The tokens are a list and not a pointer string, so a key
/// holding a `/` or a `~` needs no escaping.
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
                    InvalidCause::Shape(ShapeFailure {
                        expected: Expected::Shape(ValueShape::String),
                        found: token.found(),
                    }),
                )
                .index(index.into())
                .index(0usize.into()),
            )))),
        })
        .collect::<Result<_, _>>()?;
    let text = read_stdin_text(NAME, shell)?;
    let document = JsonDocument::parse(text.as_bytes())
        .map_err(|e| codec(NAME, CodecFailure::JsonSyntax(e)))?;
    let mut leaf = document.root();
    let mut at = String::new();
    for token in &tokens {
        leaf = step(leaf, token, &at).map_err(|why| codec(NAME, CodecFailure::JsonPointer(why)))?;
        at.push('/');
        at.push_str(&pointer_token(token));
    }
    let value = user::read(leaf).map_err(|e| codec(NAME, CodecFailure::JsonNumber(e)))?;
    site.admitted(NAME, Value::from(value), shell)
}

/// JSON Lines: a JSON text on each line the one line rule splits, a blank line
/// holding none.  Each line parses alone, so the line an error names is the
/// input's and serde's own position is only a column.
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
                CodecFailure::JsonLine(CodecFailureJsonLine {
                    line: n.into(),
                    cause,
                }),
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
    invalid(operation, InvalidCause::Codec(cause))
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
        csv::ErrorKind::Utf8 { pos, err } => CsvReadFailure::Utf8(CsvReadFailureUtf8 {
            position: pos.as_ref().map(csv_position),
            field: err.field().into(),
            valid_up_to: err.valid_up_to().into(),
        }),
        csv::ErrorKind::UnequalLengths {
            pos,
            expected_len,
            len,
        } => CsvReadFailure::UnequalLengths(CsvReadFailureUnequalLengths {
            position: pos.as_ref().map(csv_position),
            expected: (*expected_len).into(),
            got: (*len).into(),
        }),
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
                    CodecFailure::CsvKeys(CodecFailureCsvKeys {
                        has_row: has.into(),
                        lacks_row: lacks.into(),
                        key: key.into(),
                    }),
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
        CodecFailure::CsvCell(CodecFailureCsvCell {
            row: row.into(),
            key: key.into(),
            found: value.shape(),
        }),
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

/// `echo`'s base-frame body: the argv rendered ([`Value::render_argv`]),
/// single-space intercalate, trailing newline to the byte channel.  `()` is
/// nothing to print, which the checker refuses and this backstops.
pub(super) fn builtin_echo(
    args: &[Value],
    _mooring: &crate::shell::runtime::Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    if let Some(index) = args.iter().position(|arg| matches!(arg.view(), View::Unit)) {
        return Err(Error::new(Reason::Invalid(Box::new(
            InvalidFailure::new(
                "echo".into(),
                InvalidCause::Shape(ShapeFailure {
                    expected: Expected::AnyOf(vec![
                        ValueShape::Bool,
                        ValueShape::Int,
                        ValueShape::Float,
                        ValueShape::String,
                        ValueShape::Bytes,
                        ValueShape::List,
                        ValueShape::Map,
                        ValueShape::Variant,
                        ValueShape::Block,
                        ValueShape::Handle,
                    ]),
                    found: crate::fact::Found::Unit,
                }),
            )
            .index(index.into()),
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

/// Encode `v` as JSON, refusing whatever has no faithful JSON form rather
/// than erasing it; Bytes become the integer array `ints-to-bytes` accepts
/// back.
///
/// # Errors
/// If `v` or anything nested within it is a block or handle.
fn value_to_json(v: &Value) -> Result<String, CodecFailureNotJson> {
    FOValue::try_from(v)
        .map(|fo| json::write(&fo, CompactFormatter, Spelling::Codec))
        .map_err(|e| CodecFailureNotJson {
            leaf: e.leaf.into(),
            nested: e.nested,
        })
}

pub(super) fn builtin_to_json(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let json = value_to_json(&args[0]).map_err(|e| codec("to-json", CodecFailure::NotJson(e)))?;
    write_encoded(json.as_bytes(), shell)
}

/// JSON Lines: each element as `to-json` writes it, compact and so free of
/// LF, then a `\n`.  Every element encodes before any byte is written.
pub(super) fn builtin_to_jsonl(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let mut text = String::new();
    for (i, item) in args[0].as_list("to-jsonl")?.iter().enumerate() {
        let json = value_to_json(item).map_err(|e| {
            Error::new(Reason::Invalid(Box::new(
                InvalidFailure::new(
                    "to-jsonl".into(),
                    InvalidCause::Codec(CodecFailure::NotJson(e)),
                )
                .index(i.into()),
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
    use crate::data::datum::Datum;
    use crate::fact::{
        CodecJsonNumberFailure, DataStep, Found, JsonCategory, JsonShape, JsonSyntaxFailure,
        JsonValueNumberCause,
    };
    use crate::shell::runtime::{Break, Env, block_over};
    use crate::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};

    fn input(bytes: &[u8]) -> Shell {
        let mut shell = crate::test_helper::core_shell();
        shell.io.stdin =
            crate::io::Source::Reader(crate::io::SourceReader::from_bytes(bytes.to_vec()).unwrap());
        shell
    }

    fn site(ty: &crate::ty::Ty) -> Arc<Site> {
        let mut u = crate::typecheck::Unifier::new();
        let id = u.embed_ty(ty);
        Arc::new(u.snapshot_site(id, crate::ty::UnitId::fresh()))
    }

    fn failure(result: Settled<Value>) -> InvalidFailure {
        let Err(Break::Error(error)) = result else {
            panic!("expected invalid input")
        };
        assert_eq!(error.hints(), []);
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid input")
        };
        let encoded = failure.clone().encode();
        let decoded = InvalidFailure::decode(&encoded).unwrap();
        assert_eq!(decoded, *failure);
        assert_eq!(decoded.describe(), failure.describe());
        assert_eq!(decoded.advice(), failure.advice());
        *failure
    }

    #[test]
    fn json_numbers_syntax_and_pointer_failures_keep_their_causes() {
        let from_json = |bytes: &[u8]| {
            failure(builtin_from_json(
                &[],
                &site(&crate::ty::Ty::unit()),
                &Mooring::adrift(),
                &mut input(bytes),
            ))
            .cause
        };
        assert!(matches!(
            from_json(b"{"),
            InvalidCause::Codec(CodecFailure::JsonSyntax(JsonSyntaxFailure {
                class: JsonCategory::Eof,
                ..
            }))
        ));
        assert_eq!(
            from_json(b"[1e400]"),
            InvalidCause::Codec(CodecFailure::JsonNumber(CodecJsonNumberFailure {
                text: "1e400".into(),
                cause: JsonValueNumberCause::NonFinite
            }))
        );
        let document = JsonDocument::parse(br#"{"a": [1], "b": true, "a": [1, 2]}"#).unwrap();
        let doc = document.root();
        let missing = step(doc, "z", "").unwrap_err();
        assert_eq!(missing.at, "");
        assert_eq!(missing.token, "z");
        assert_eq!(
            missing.cause,
            JsonPointerCause::MissingMember(vec!["a".into(), "b".into()])
        );
        let a = step(doc, "a", "").unwrap();
        assert_eq!(a.source(), b"[1, 2]");
        for token in ["2", "01", "-1", "-"] {
            assert_eq!(
                step(a, token, "/a").unwrap_err().cause,
                JsonPointerCause::NoElement(2usize.into())
            );
        }
        assert_eq!(step(a, "1", "/a").unwrap().source(), b"2");
        assert_eq!(
            step(step(doc, "b", "").unwrap(), "a", "/b")
                .unwrap_err()
                .cause,
            JsonPointerCause::Scalar(JsonShape::Bool)
        );
        let mut shell = input(b"{}");
        let failure = failure(builtin_from_json_at(
            &[Value::list(vec![Value::int(2)])],
            &site(&crate::ty::Ty::unit()),
            &Mooring::adrift(),
            &mut shell,
        ));
        assert_eq!(
            failure.path,
            vec![
                DataStep::Index(0usize.into()),
                DataStep::Index(0usize.into())
            ]
        );
        assert!(matches!(
            failure.cause,
            InvalidCause::Shape(ShapeFailure {
                found: Found::Int(2),
                ..
            })
        ));
    }

    #[test]
    fn json_of_any_depth_is_written_and_read() {
        on_a_small_stack(|| {
            let text = "[".repeat(DEPTH) + &"]".repeat(DEPTH);
            let deep = Value::from(deep_list(DEPTH));
            let json = value_to_json(&deep).unwrap();
            assert!(json == text, "a deep list is written as nested arrays");
            let Err(Break::Error(error)) = builtin_from_json(
                &[],
                &site(&crate::ty::Ty::unit()),
                &Mooring::adrift(),
                &mut input(text.as_bytes()),
            ) else {
                panic!("a list is no unit")
            };
            let Reason::Invalid(refusal) = error.reason else {
                panic!("invalid input")
            };
            assert!(matches!(refusal.cause, InvalidCause::Admission(_)));
        });
    }

    #[test]
    fn json_lines_keep_real_input_lines_and_encoding_element_positions() {
        for (bytes, numeric) in [
            (&b"\n \t\n{\n"[..], false),
            (&b"\n\n18446744073709551615\n"[..], true),
        ] {
            let mut shell = input(bytes);
            let failure = failure(builtin_from_jsonl(
                &[],
                &site(&crate::ty::Ty::list(crate::ty::Ty::unit())),
                &Mooring::adrift(),
                &mut shell,
            ));
            assert!(failure.describe().starts_with("from-jsonl: input line 3: "));
            assert_eq!(failure.advice(), [] as [String; 0]);
            let InvalidCause::Codec(CodecFailure::JsonLine(line)) = failure.cause else {
                panic!("input line")
            };
            assert_eq!(line.line, 3usize.into());
            assert_eq!(matches!(line.cause, JsonValueFailure::Number(_)), numeric);
        }
        let block = block_over(&Env::EMPTY);
        for (value, nested) in [
            (block.clone(), false),
            (Value::list(vec![block.clone()]), true),
        ] {
            let cause = value_to_json(&value).unwrap_err();
            assert_eq!(
                cause,
                CodecFailureNotJson {
                    leaf: crate::fact::OpaqueKind::Block,
                    nested
                }
            );
        }
        let mut shell = input(b"");
        let failure = failure(builtin_to_jsonl(
            &[Value::list(vec![Value::int(1), block])],
            &mut shell,
        ));
        assert_eq!(failure.path, vec![DataStep::Index(1usize.into())]);
        assert!(matches!(
            failure.cause,
            InvalidCause::Codec(CodecFailure::NotJson(CodecFailureNotJson {
                nested: false,
                ..
            }))
        ));
    }

    #[test]
    fn csv_library_projection_keeps_positions_and_foreign_subcauses() {
        let mut reader = csv::Reader::from_reader(&b"a,b\n1\n"[..]);
        reader.headers().unwrap();
        let error = reader.records().next().unwrap().unwrap_err();
        let CsvReadFailure::UnequalLengths(width) = csv_failure(&error) else {
            panic!("unequal widths")
        };
        assert_eq!(width.expected, 2usize.into());
        assert_eq!(width.got, 1usize.into());
        assert!(width.position.is_some());
        let mut reader = csv::Reader::from_reader(&b"a\n\xff\n"[..]);
        reader.headers().unwrap();
        let error = reader.records().next().unwrap().unwrap_err();
        assert!(
            matches!(csv_failure(&error), CsvReadFailure::Utf8(CsvReadFailureUtf8 { field, valid_up_to, position: Some(_) }) if field == 0usize.into() && valid_up_to == 0usize.into())
        );
    }

    #[test]
    fn csv_local_validation_retains_headers_keys_and_cell_heads() {
        let mut shell = input(b"a,a\n1,2\n");
        assert!(
            matches!(failure(builtin_from_csv(&[], &site(&crate::ty::Ty::unit()), &Mooring::adrift(), &mut shell)).cause,
            InvalidCause::Codec(CodecFailure::CsvDuplicateHeader(header)) if header == "a")
        );
        assert_eq!(
            failure(builtin_to_csv(
                &[Value::list(vec![Value::map(vec![])])],
                &mut shell
            ))
            .cause,
            InvalidCause::Codec(CodecFailure::CsvNoColumns)
        );
        let rows = Value::list(vec![
            Value::map(vec![("a".into(), Value::int(1))]),
            Value::map(vec![]),
        ]);
        assert_eq!(
            failure(builtin_to_csv(&[rows], &mut shell)).cause,
            InvalidCause::Codec(CodecFailure::CsvKeys(CodecFailureCsvKeys {
                has_row: 0usize.into(),
                lacks_row: 1usize.into(),
                key: "a".into(),
            }))
        );
        assert_eq!(
            failure(csv_cell(&Value::UNIT, 4, "a").map(Value::string)).cause,
            InvalidCause::Codec(CodecFailure::CsvCell(CodecFailureCsvCell {
                row: 4usize.into(),
                key: "a".into(),
                found: ValueShape::Unit,
            }))
        );
    }

    #[test]
    fn decoder_arity_and_echo_refusals_keep_counts_and_indices() {
        let failure = failure(no_arguments(&[Value::UNIT], "from-string").map(|()| Value::UNIT));
        assert_eq!(
            failure.cause,
            InvalidCause::Arity(ArityFailure {
                expected: CountRule::Exactly(0usize.into()),
                got: 1usize.into()
            })
        );
        assert_eq!(
            failure.advice(),
            [
                "to decode a value in hand, pipe it through the matching encoder: `to-string $text | from-string`"
            ]
        );
        let mut shell = input(b"");
        let failure = self::failure(builtin_echo(
            &[Value::string("x"), Value::UNIT],
            &Mooring::adrift(),
            &mut shell,
        ));
        assert_eq!(failure.path, vec![DataStep::Index(1usize.into())]);
        assert_eq!(
            failure.advice(),
            [crate::ty::RefusedArg::Unit.remedy("echo")]
        );
        assert!(matches!(
            failure.cause,
            InvalidCause::Shape(ShapeFailure {
                found: Found::Unit,
                ..
            })
        ));
    }

    #[test]
    fn bytes_to_string_decodes_valid_utf8_and_refuses_invalid_bytes() {
        let decoded = builtin_bytes_to_string(&[Value::bytes(b"hello \xc3\xa9".to_vec())])
            .expect("valid UTF-8");
        assert_eq!(decoded.as_str("test").unwrap(), "hello é");

        let failure = failure(builtin_bytes_to_string(&[Value::bytes(vec![0xff])]));
        assert_eq!(failure.operation, "bytes-to-string");
        assert_eq!(
            failure.cause,
            InvalidCause::Codec(CodecFailure::Utf8(CodecFailureUtf8 {
                subject: Utf8Subject::Input,
                cause: Utf8Failure {
                    valid_up_to: 0usize.into(),
                    error_len: Some(1usize.into()),
                },
            }))
        );
        assert_eq!(
            failure.advice(),
            ["`str $bytes` replaces invalid UTF-8 with \u{fffd}"]
        );
    }

    #[test]
    fn cancelled_scope_stops_read_stdin_bytes_and_decoders() {
        use crate::process::{CancelCause, DurableRoot, Scope};
        use crate::shell::runtime::{Escape, Stop};

        let scope = DurableRoot::default().child();
        scope.cancel(CancelCause::Interrupted);
        let assert_stopped = |result: Settled<Value>| {
            assert!(matches!(
                result,
                Err(Break::Escape(Escape::Stopped(Stop {
                    cause: CancelCause::Interrupted,
                    owner: Some(owner),
                    ..
                }))) if owner == scope.id()
            ));
        };

        let mut shell = input(b"{");
        shell.scope = Scope::clone(&scope);
        assert_stopped(read_stdin_bytes("from-bytes", &shell).map(Value::bytes));

        for bytes in [&b"{"[..], &b"1"[..]] {
            let mut shell = input(bytes);
            shell.scope = Scope::clone(&scope);
            assert_stopped(builtin_from_json(
                &[],
                &site(&crate::ty::Ty::unit()),
                &Mooring::adrift(),
                &mut shell,
            ));
        }

        let mut shell = input(b"a,b\n1\n");
        shell.scope = Scope::clone(&scope);
        assert_stopped(builtin_from_csv(
            &[],
            &site(&crate::ty::Ty::unit()),
            &Mooring::adrift(),
            &mut shell,
        ));

        let mut shell = input(b"first\nsecond\n");
        shell.scope = Scope::clone(&scope);
        assert_stopped(builtin_from_lines(&[], &shell));

        let mut shell = input(b"1\n{\n");
        shell.scope = Scope::clone(&scope);
        assert_stopped(builtin_from_jsonl(
            &[],
            &site(&crate::ty::Ty::list(crate::ty::Ty::unit())),
            &Mooring::adrift(),
            &mut shell,
        ));
    }

    #[cfg(unix)]
    #[test]
    fn mid_read_cancellation_stops_json_and_jsonl_instead_of_codec_failure() {
        use crate::process::{CancelCause, DurableRoot, Scope};
        use crate::shell::runtime::{Escape, Stop};
        use std::io::Write;
        use std::time::{Duration, Instant};

        for (payload, is_jsonl) in [(&b"{"[..], false), (&b"1\n{"[..], true)] {
            let (r, mut w) = crate::process::cloexec_pipe().expect("data pipe");
            w.write_all(payload).expect("write");

            let mut shell = crate::test_helper::core_shell();
            let scope = DurableRoot::default().child();
            shell.scope = Scope::clone(&scope);
            shell.io.stdin = crate::io::Source::Reader(crate::io::SourceReader::pipe(r));

            let canceller_scope = scope.clone();
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                canceller_scope.cancel(CancelCause::Interrupted);
            });

            let start = Instant::now();
            let result = if is_jsonl {
                builtin_from_jsonl(
                    &[],
                    &site(&crate::ty::Ty::list(crate::ty::Ty::unit())),
                    &Mooring::adrift(),
                    &mut shell,
                )
            } else {
                builtin_from_json(
                    &[],
                    &site(&crate::ty::Ty::unit()),
                    &Mooring::adrift(),
                    &mut shell,
                )
            };
            assert!(matches!(
                result,
                Err(Break::Escape(Escape::Stopped(Stop {
                    cause: CancelCause::Interrupted,
                    owner: Some(owner),
                    ..
                }))) if owner == scope.id()
            ));
            assert!(start.elapsed() < crate::test_helper::NEVER_RETURNS);
            canceller.join().expect("cancel thread");
            drop(w);
        }
    }
}
