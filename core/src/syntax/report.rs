//! A parse failure as a [`Report`].

use super::lexer::LexErrorKind;
use super::parser::{OPERATOR_COMPUTES, ParseError, ParseErrorKind, Place, Reading};
use super::quote::one_word;
use crate::diagnostic::{Label, Report};
use crate::source::{Source, Span};

fn label(span: Option<Span>, text: impl Into<String>) -> Label {
    Label {
        span,
        text: text.into(),
    }
}

impl ParseError {
    /// Two labels where the failure's structure gives two; otherwise one red
    /// label on the offending token, or on the end of input.
    pub fn report(&self, src: &Source) -> Report {
        let plain = |text: Option<&String>, hint: Option<&String>| Report {
            code: "P0001",
            message: self.message.clone(),
            at: Some(label(self.span, text.map_or("here", String::as_str))),
            also: None,
            hint: hint.cloned(),
        };
        match &self.kind {
            ParseErrorKind::Lex(kind) => {
                lex_report(src, kind, self.span).unwrap_or_else(|| plain(None, None))
            }
            ParseErrorKind::Touching { atoms, program } => self.touching(src, atoms, *program),
            ParseErrorKind::RunsOn {
                place,
                whole,
                head,
                reading,
            } => self.runs_on(src, *place, *whole, *head, reading),
            ParseErrorKind::Plain { label, hint } => plain(label.as_ref(), hint.as_ref()),
        }
    }

    /// Touching atoms, and their spelling as one string where there is one.
    fn touching(&self, src: &Source, atoms: &[Span], program: bool) -> Report {
        let text = |atom: &Span| &src.as_str()[atom.range()];
        let apart = "put a space between them for separate words";
        let caret = if program { "^" } else { "" };
        Report {
            code: "P0002",
            message: self.message.clone(),
            at: Some(label(self.span, "this word starts with no space before it")),
            also: Some(label(atoms.first().copied(), "this word ends here")),
            hint: Some(match one_word(atoms.iter().map(text)) {
                Some(one) => format!("{apart}, or write one: {caret}{one}"),
                None => apart.into(),
            }),
        }
    }

    /// More where one value is due: a command for `!{…}`, an expression for
    /// `$[…]`, or in an entry a missing `,`, which leads when a newline
    /// follows the value.
    fn runs_on(
        &self,
        src: &Source,
        place: Place,
        whole: Span,
        head: Span,
        reading: &Reading,
    ) -> Report {
        let text = &src.as_str()[whole.range()];
        let gap = &src.as_str()[head.end as usize..whole.end as usize];
        let broken = gap[..gap.len() - gap.trim_start().len()].contains('\n');
        let comma = "if these are separate entries, put `,` between them";
        let run = || format!("`{text}` runs a command: write `!{{{text}}}`");
        let hint = match (reading, place) {
            (Reading::Statement(word), _) => format!(
                "`{word}` begins a statement: write `!{{{word} …}}`, or bind it first with `let`"
            ),
            (Reading::Binding, _) => "a `let` binds for the statements after it, so it is no \
                 value: write the `let` first, and put its name here"
                .into(),
            (Reading::Command, Place::Entry) if broken => {
                format!("{comma}; or, to run a command, write the entry as `!{{…}}`")
            }
            (Reading::Command, Place::Entry) => format!("{}, or, {comma}", run()),
            (Reading::Command, Place::Condition) => run(),
            (Reading::Expression, _) => format!("{OPERATOR_COMPUTES}: write `$[{text}]`"),
            (Reading::Value, Place::Entry) => comma.into(),
            (Reading::Value, Place::Condition) => {
                "the body follows the condition directly, as in `if $c { … }`".into()
            }
        };
        let (says, also) = match reading {
            Reading::Statement(_) | Reading::Binding => ("this is a statement, not a value", None),
            Reading::Command | Reading::Expression | Reading::Value => (
                "this is more than one value",
                Some(label(Some(head), "its first value ends here")),
            ),
        };
        Report {
            code: "P0003",
            message: self.message.clone(),
            at: Some(label(Some(whole), says)),
            also,
            hint: Some(hint),
        }
    }
}

/// Prose for the help line: "`{…}` opened at 1:6, which itself contains …".
/// Line/column is recovered from `src` here, not carried on the error.
fn describe_inner(src: &Source, kind: &LexErrorKind) -> String {
    let pos = |span: Span| {
        let (line, col) = src.line_col(span.start);
        format!("{line}:{col}")
    };
    match kind {
        LexErrorKind::UnterminatedBalanced {
            open,
            close,
            opened,
        } => format!("`{open}…{close}` opened at {}", pos(*opened)),
        LexErrorKind::UnclosedDeref { opened } => format!("`$(…)` opened at {}", pos(*opened)),
        LexErrorKind::UnterminatedString {
            form,
            opened,
            inner,
        } => {
            let head = format!("{form} opened at {}", pos(*opened));
            match inner {
                Some(i) => format!("{head}, which itself contains {}", describe_inner(src, i)),
                None => head,
            }
        }
        LexErrorKind::Mismatched { .. }
        | LexErrorKind::OpenerInRaw { .. }
        | LexErrorKind::Other(_) => "an unrelated lexer error".into(),
    }
}

/// `None` for `Other(_)`, so the caller falls back to the single-label form.
/// `at` is where the lexer stopped.  Codes are never reused: the next lex
/// diagnostic takes L0008.
fn lex_report(src: &Source, kind: &LexErrorKind, at: Option<Span>) -> Option<Report> {
    let report = |code, opened: &Span, text, also, hint| Report {
        code,
        message: kind.headline(),
        at: Some(label(Some(*opened), text)),
        also,
        hint,
    };
    Some(match kind {
        LexErrorKind::UnterminatedString {
            form,
            opened,
            inner,
        } => report(
            "L0001",
            opened,
            format!("{form} opened here"),
            Some(label(
                None,
                format!("expected closing `{}` here", form.closing()),
            )),
            inner.as_ref().map(|i| {
                format!(
                    "nested {} was not closed before EOF",
                    describe_inner(src, i)
                )
            }),
        ),
        LexErrorKind::UnterminatedBalanced {
            open,
            close,
            opened,
        } => report(
            "L0002",
            opened,
            format!("`{open}` opened here"),
            None,
            Some(format!("expected closing `{close}` before end of input")),
        ),
        LexErrorKind::UnclosedDeref { opened } => report(
            "L0003",
            opened,
            "`$(` opened here".into(),
            None,
            Some("expected closing `)` before end of input".into()),
        ),
        LexErrorKind::Mismatched {
            open,
            opened,
            close,
        } => Report {
            code: "L0006",
            message: kind.headline(),
            at: Some(label(at, format!("`{close}` closes nothing"))),
            also: Some(label(Some(*opened), format!("`{open}` opened here"))),
            hint: None,
        },
        LexErrorKind::OpenerInRaw { level, opened } => {
            let hashes = "#".repeat(*level);
            Report {
                code: "L0007",
                message: kind.headline(),
                at: Some(label(at, format!("`{hashes}'` inside the string"))),
                also: Some(label(
                    Some(*opened),
                    format!(
                        "raw string opened here; expected `'{hashes}` before the marked `{hashes}'`"
                    ),
                )),
                hint: Some(format!(
                    "a literal `{hashes}'` needs a fence of `{}` `#`s",
                    level + 1
                )),
            }
        }
        LexErrorKind::Other(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{SourceFile, SourceOrigin};

    fn file_origin(path: &str) -> SourceOrigin {
        SourceOrigin::File(SourceFile::new(path).expect("UTF-8"))
    }

    fn drawn(file: &str, text: &str, err: &ParseError) -> String {
        let src = Source::from_text(file_origin(file), text);
        err.report(&src).render(&src)
    }

    #[test]
    fn a_statement_entry_is_not_labelled_a_value() {
        for src in ["[k: if $c { 1 } else { 2 }]", "[k: let x = 1]"] {
            let err = crate::syntax::parser::parse(src).unwrap_err();
            let output = drawn("test.ral", src, &err);
            assert!(
                output.contains("this is a statement, not a value"),
                "{src}:\n{output}"
            );
            assert!(
                !output.contains("its first value ends here"),
                "{src}:\n{output}"
            );
        }
    }

    /// Each lexical error's code, and the spans it labels.
    #[test]
    fn a_lexical_report_points_at_the_fault_and_its_opener() {
        for (text, code, at, also) in [
            ("echo 'x", "L0001", 5..6, None),
            ("[a, b", "L0002", 0..1, None),
            ("echo $(x", "L0003", 5..7, None),
            ("{ ]", "L0006", 2..3, Some(0..1)),
            ("#'a #'b'#", "L0007", 4..6, Some(0..2)),
            ("##'a ##'b'##", "L0007", 5..8, Some(0..3)),
        ] {
            let err = crate::syntax::parser::parse(text).unwrap_err();
            let report = err.report(&Source::from_text(file_origin("t.ral"), text));
            let span = |label: Option<Label>| label.and_then(|l| l.span).map(Span::range);
            assert_eq!(report.code, code, "{text:?}");
            assert_eq!(
                (span(report.at), span(report.also)),
                (Some(at), also),
                "{text:?}"
            );
        }
    }
}
