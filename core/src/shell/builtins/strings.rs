//! String, regex, shell-word, and value-coercion builtins.

use crate::data::Finite;
use crate::error::Error;
use crate::fact::{CodecFailure, IntOrFloat, InvalidCause, NumberFault, Projection};
use crate::shell::runtime::{Settled, Value, View};
use crate::ty::Kind;

use super::util::{line_list, read_lines, regex_failure};
use std::sync::LazyLock;

/// The count or position `arg`, which `operation` calls `which`.
pub(super) fn as_index(arg: &Value, which: &str, operation: &str) -> Settled<usize> {
    let index = arg.expect_in(operation, 0, i64::MAX);
    index.map_err(|error| error.at(Projection::Field(which.into())).into())
}

pub(super) fn builtin_upper(args: &[Value]) -> Settled<Value> {
    Ok(Value::string(args[0].as_str("upper")?.to_uppercase()))
}

pub(super) fn builtin_lower(args: &[Value]) -> Settled<Value> {
    Ok(Value::string(args[0].as_str("lower")?.to_lowercase()))
}

pub(super) fn builtin_dedent(args: &[Value]) -> Settled<Value> {
    Ok(Value::string(dedent(args[0].as_str("dedent")?)))
}

pub(super) fn builtin_join(args: &[Value]) -> Settled<Value> {
    let sep = args[0].as_str("intercalate")?;
    let items = args[1].as_list("intercalate")?;
    Ok(Value::string(
        items
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(sep),
    ))
}

pub(super) fn builtin_slice(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("slice")?;
    let start = as_index(&args[1], "start", "slice")?;
    let length = as_index(&args[2], "count", "slice")?;
    Ok(Value::string(
        s.chars().skip(start).take(length).collect::<String>(),
    ))
}

/// Split a string using the `from-lines` line-ending rules.
pub(super) fn builtin_lines(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("lines")?;
    line_list(read_lines("lines", s.as_bytes()))
}

/// Uses Unicode scalar values, matching `slice`'s indexing unit.
pub(super) fn builtin_chars(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("chars")?;
    Ok(Value::list(
        s.chars().map(|c| Value::string(c.to_string())).collect(),
    ))
}

pub(super) fn builtin_posix_split(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("posix-split")?;
    // shlex signals every malformed shape as a bare `None`, so one message covers all.
    let parts =
        shlex::split(s).ok_or_else(|| Error::invalid("posix-split", CodecFailure::PosixSplit))?;
    Ok(Value::list(parts.into_iter().map(Value::string).collect()))
}

pub(super) fn builtin_posix_quote(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("posix-quote")?;
    let quoted = shlex::try_quote(s)
        .map_err(|_| Error::invalid("posix-quote", CodecFailure::PosixQuoteNul))?;
    Ok(Value::string(quoted))
}

pub(super) fn builtin_ral_quote(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("ral-quote")?;
    Ok(Value::string(crate::syntax::quote_word(s).into_owned()))
}

pub(super) fn builtin_re_quote(args: &[Value]) -> Settled<Value> {
    let s = args[0].as_str("re-quote")?;
    // `regex::escape` leaves whitespace, which `(?x)` skips; only ASCII may follow a `\`.
    let quoted: String = (regex::escape(s).chars())
        .map(|c| match c {
            _ if !c.is_whitespace() => c.to_string(),
            _ if c.is_ascii() => format!("\\{c}"),
            _ => c.escape_unicode().to_string(),
        })
        .collect();
    Ok(Value::string(quoted))
}

fn compile_regex(ctx: &str, pattern: &str) -> Settled<regex::Regex> {
    regex::Regex::new(pattern)
        .map_err(|e| Error::invalid(ctx, CodecFailure::Regex(regex_failure(pattern, &e))).into())
}

/// Compile `args[0]`, hand the regex to `f`.
fn with_regex(
    ctx: &'static str,
    args: &[Value],
    f: impl FnOnce(&regex::Regex, &[Value]) -> Settled<Value>,
) -> Settled<Value> {
    let re = compile_regex(ctx, args[0].as_str(ctx)?)?;
    f(&re, args)
}

/// `text`, unless a `$` in it names a group `re` lacks, where the regex crate would write nothing.
fn replacement<'a>(op: &str, re: &regex::Regex, text: &'a str) -> Settled<&'a str> {
    // The `$`s as the regex crate reads them: `$$`, `${name}`, `$name`; any other is itself.
    static DOLLAR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\$(?:\$|\{([^}]*)\}|([0-9A-Za-z_]+))").expect("a literal pattern")
    });
    let lacks = |name: &&str| match name.parse::<usize>() {
        Ok(number) => number >= re.captures_len(),
        Err(_) => !re.capture_names().flatten().any(|group| group == *name),
    };
    let names = DOLLAR
        .captures_iter(text)
        .filter_map(|dollar| dollar.get(1).or_else(|| dollar.get(2)));
    match names.map(|name| name.as_str()).find(lacks) {
        Some(name) => Err(Error::invalid(op, CodecFailure::ReplacementGroup(name.into())).into()),
        None => Ok(text),
    }
}

/// Errors unless the pattern matches exactly once, like its literal counterpart
/// [`builtin_string_replace`]; [`builtin_replace_all`] is the every-match variant.
pub(super) fn builtin_replace(args: &[Value]) -> Settled<Value> {
    with_regex("re-replace", args, |re, args| {
        let with = replacement("re-replace", re, args[1].as_str("re-replace")?)?;
        let input = args[2].as_str("re-replace")?;
        let matches = re.find_iter(input).count();
        if matches != 1 {
            return Err(match_count("re-replace", re.as_str(), matches).into());
        }
        Ok(Value::string(re.replace(input, with)))
    })
}

/// Byte offsets of every occurrence of `from` in `input`, **overlaps included**.
///
/// `"aa"` occurs twice in `"aaa"`, so a needle that overlaps itself cannot pass
/// for unique.  `pub` so exarch's `edit-replace` counts the way this does.
pub fn occurrence_starts(input: &str, from: &str) -> Vec<usize> {
    debug_assert!(
        !from.is_empty(),
        "an empty needle has no occurrence to name"
    );
    // Step by the first char, not one byte: an occurrence begins on a char
    // boundary, so nothing between two overlapping hits is skipped.
    let step = from.chars().next().map_or(1, char::len_utf8);
    let mut starts = Vec::new();
    let mut i = 0;
    while let Some(offset) = input[i..].find(from) {
        let at = i + offset;
        starts.push(at);
        i = at + step;
    }
    starts
}

/// Literal replace of the unique occurrence of `from` in `s` with `to`.
///
/// No regex, so braces, dollars, and backslashes are verbatim.  Counts through
/// [`occurrence_starts`], which exarch's `edit-replace` shares.
///
/// # Errors
/// If given fewer than three arguments, if `from` is empty, or if `from` does not
/// occur in `s` exactly once.
pub(crate) fn builtin_string_replace(args: &[Value]) -> Settled<Value> {
    let from = args[0].as_str("string-replace")?;
    let to = args[1].as_str("string-replace")?;
    let input = args[2].as_str("string-replace")?;
    if from.is_empty() {
        return Err(Error::invalid("string-replace", CodecFailure::EmptyReplacementPattern).into());
    }
    let matches = occurrence_starts(input, from).len();
    if matches != 1 {
        return Err(match_count("string-replace", from, matches).into());
    }
    Ok(Value::string(input.replacen(from, to, 1)))
}

pub(super) fn builtin_replace_all(args: &[Value]) -> Settled<Value> {
    with_regex("re-replace-all", args, |re, args| {
        let with = replacement("re-replace-all", re, args[1].as_str("re-replace-all")?)?;
        let input = args[2].as_str("re-replace-all")?;
        Ok(Value::string(re.replace_all(input, with)))
    })
}

pub(super) fn builtin_split(args: &[Value]) -> Settled<Value> {
    with_regex("re-split", args, |re, args| {
        let input = args[1].as_str("re-split")?;
        Ok(Value::list(re.split(input).map(Value::string).collect()))
    })
}

pub(super) fn builtin_match(args: &[Value]) -> Settled<Value> {
    with_regex("re-match", args, |re, args| {
        let matched = re.is_match(args[1].as_str("re-match")?);
        Ok(Value::bool(matched))
    })
}

pub(super) fn builtin_find_match(args: &[Value]) -> Settled<Value> {
    with_regex("re-find-match", args, |re, args| {
        let input = args[1].as_str("re-find-match")?;
        match re.find(input) {
            Some(m) => Ok(Value::string(m.as_str())),
            None => Err(match_count("re-find-match", re.as_str(), 0).into()),
        }
    })
}

pub(super) fn builtin_find_matches(args: &[Value]) -> Settled<Value> {
    with_regex("re-find-matches", args, |re, args| {
        let input = args[1].as_str("re-find-matches")?;
        Ok(Value::list(
            re.find_iter(input)
                .map(|m| Value::string(m.as_str()))
                .collect(),
        ))
    })
}

/// The longest prefix of `a` that also begins `b`.
fn common_prefix<'a>(a: &'a str, b: &str) -> &'a str {
    let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y);
    &a[..shared.map(|(c, _)| c.len_utf8()).sum()]
}

/// Drop one blank framing line at each end, then from every line what it shares
/// with the margin: the longest whitespace prefix of all non-blank lines.
fn dedent(s: &str) -> String {
    let s = match s.split_once('\n') {
        Some((first, rest)) if first.trim().is_empty() => rest,
        _ => s,
    };
    let s = match s.rsplit_once('\n') {
        Some((rest, last)) if last.trim().is_empty() => rest.strip_suffix('\r').unwrap_or(rest),
        _ => s,
    };
    let margin = s
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(|line| &line[..line.len() - line.trim_start().len()])
        .reduce(common_prefix)
        .unwrap_or_default();
    s.split('\n')
        .map(|line| &line[common_prefix(line, margin).len()..])
        .collect::<Vec<_>>()
        .join("\n")
}

fn match_count(operation: &str, pattern: &str, matches: usize) -> Error {
    Error::invalid(
        operation,
        CodecFailure::MatchCount {
            pattern: pattern.into(),
            matches: matches.into(),
        },
    )
}

pub(super) fn builtin_to_int(args: &[Value]) -> Settled<Value> {
    Ok(Value::int(args[0].read_int("int")?))
}

pub(super) fn builtin_to_float(args: &[Value]) -> Settled<Value> {
    match args[0].view() {
        View::Int(n) => Ok(Value::float(Finite::from(n))),
        View::Float(f) => Ok(Value::float(f)),
        View::String(s) => {
            let why = match s.trim().parse::<f64>().map(Finite::new) {
                Ok(Some(f)) => return Ok(Value::float(f)),
                Ok(None) => NumberFault::NonFinite,
                Err(_) => NumberFault::Syntax,
            };
            let cause = InvalidCause::Number {
                text: s.to_string(),
                target: IntOrFloat::Float,
                why,
            };
            Err(Error::invalid("float", cause).into())
        }
        _ => Err(args[0].expected("float", Kind::Numeric).into()),
    }
}

/// The renderer `echo` lowers through ([`Value`]'s `Display`).  Bytes go lossy
/// here; `from-string` is the faithful decode, and errors on invalid UTF-8.
pub(super) fn builtin_to_string(args: &[Value]) -> Value {
    match args[0].view() {
        View::String(_) => args[0].clone(),
        _ => Value::string(args[0].to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::Reason;
    use crate::shell::runtime::Break;

    fn cause(result: Settled<Value>) -> InvalidCause {
        match result {
            Err(Break::Error(Error {
                reason: Reason::Invalid(failure),
                ..
            })) => failure.detail.cause,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_number_is_parsed_trimmed_and_refused_with_its_fault() {
        use IntOrFloat::{Float, Int};
        let parse = |target, text: &str| match target {
            Int => builtin_to_int(&[Value::string(text)]),
            Float => builtin_to_float(&[Value::string(text)]),
        };
        assert_eq!(parse(Int, " 42\n").unwrap(), Value::int(42));
        let float = Value::float(Finite::new(-2.25).unwrap());
        assert_eq!(parse(Float, "\t-2.25 ").unwrap(), float);
        for (target, text, why) in [
            (Int, "garbage", NumberFault::Syntax),
            (Int, "9223372036854775808", NumberFault::OutOfRange),
            (Int, "-9223372036854775809", NumberFault::OutOfRange),
            (Float, "  bad\n", NumberFault::Syntax),
            (Float, "NaN", NumberFault::NonFinite),
            (Float, "1e999", NumberFault::NonFinite),
        ] {
            let text: String = text.into();
            let refused = cause(parse(target, &text));
            assert_eq!(refused, InvalidCause::Number { text, target, why });
        }
    }

    #[test]
    fn a_literal_replacement_counts_overlaps_and_refuses_an_empty_needle() {
        let replace = |from, input| {
            let args = [from, "x", input].map(Value::string);
            cause(builtin_string_replace(&args))
        };
        for (from, input, matches) in [("z", "abc", 0usize), ("aa", "aaa", 2)] {
            let count = CodecFailure::MatchCount {
                pattern: from.into(),
                matches: matches.into(),
            };
            assert_eq!(replace(from, input), InvalidCause::Codec(count));
        }
        let empty = CodecFailure::EmptyReplacementPattern;
        assert_eq!(replace("", "abc"), InvalidCause::Codec(empty));
    }

    #[test]
    fn a_quoted_text_is_the_regex_of_that_text_alone() {
        let ascii = (0..128u8).map(char::from);
        for c in ascii.chain("\u{85}\u{a0}\u{2003}\u{3000}é€".chars()) {
            let quote = |text: &str| {
                let quoted = builtin_re_quote(&[Value::string(text)]).unwrap();
                quoted.as_str("re-quote").unwrap().to_owned()
            };
            let text = format!("{c}{c}&&~~--\n{c}");
            let one = c.to_string();
            for flags in ["", "(?x)", "(?imsxUR)"] {
                let whole = format!("{flags}\\A{}\\z", quote(&text));
                assert!(
                    regex::Regex::new(&whole).unwrap().is_match(&text),
                    "{whole:?}"
                );
                let class = format!("{flags}\\A[!{}+]\\z", quote(&one));
                let class = regex::Regex::new(&class).unwrap();
                let members = [&one, "!", "+"].iter().all(|m| class.is_match(m));
                assert!(members && (c == '%' || !class.is_match("%")), "{class:?}");
            }
        }
    }

    #[test]
    fn quoting_a_nul_and_a_malformed_pattern_are_refused() {
        let nul = cause(builtin_posix_quote(&[Value::string("\0")]));
        assert_eq!(nul, InvalidCause::Codec(CodecFailure::PosixQuoteNul));
        let regex = cause(builtin_match(&["[", "x"].map(Value::string)));
        assert!(
            matches!(regex, InvalidCause::Codec(CodecFailure::Regex(why)) if why.pattern == "[")
        );
    }
}
