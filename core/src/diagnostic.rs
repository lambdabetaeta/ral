//! Diagnostic reports render with `ariadne` when spanned and as one line
//! otherwise.

use crate::io::ansi::{BOLD_CYAN, BOLD_RED, RESET};
use crate::io::terminal::stderr_color;
use crate::source::{Source, Span};
use ariadne::{Color, Config, IndexType, ReportKind};
use std::fmt::Write;
use std::ops::Range;

/// A span and the phrase placed beside its underline; `None` is the end of
/// the input.
#[derive(Debug, Clone)]
pub struct Label {
    pub span: Option<Span>,
    pub text: String,
}

/// One diagnostic: a red primary label, an optional yellow secondary, an
/// optional help line.  `at: None` draws no source at all.
#[derive(Debug, Clone)]
pub struct Report {
    pub code: Option<&'static str>,
    pub message: String,
    pub at: Option<Label>,
    pub also: Option<Label>,
    pub hint: Option<String>,
}

/// A compile failure with the text its carets point into.
///
/// Root and loaded module texts remain registered in the session's
/// append-only [`SourceDb`](crate::source::SourceDb), even if checking fails.
/// Each nested rejection retains the module text its own carets point into.
#[derive(Debug, Clone)]
pub struct Rejection {
    pub source: Source,
    pub reports: Vec<Report>,
    pub nested: Option<Box<Self>>,
}

impl Rejection {
    pub fn render(&self) -> String {
        let mut rendered: String = self
            .reports
            .iter()
            .map(|r| r.render(&self.source))
            .collect();
        if let Some(nested) = &self.nested {
            rendered.push_str(&nested.render());
        }
        rendered
    }

    /// Where each report points and what its code means, in fixed words: safe to
    /// show where the source, which a message may quote, is not.
    pub fn unquoted(&self) -> String {
        let nested = self
            .nested
            .iter()
            .map(|nested| format!("in that module:\n{}", nested.unquoted()));
        let lines: Vec<_> = (self.reports.iter())
            .map(|report| {
                let code = report.code.unwrap_or_default();
                // Past the end is the end.
                let span = report.at.as_ref().and_then(|at| at.span);
                let place = self
                    .source
                    .line_col(span.map_or(u32::MAX, |span| span.start));
                unquoted_line(place, code, meaning(code))
            })
            .chain(nested)
            .collect();
        lines.join("\n")
    }
}

pub(crate) fn unquoted_line((line, col): (u32, u32), code: &str, what: &'static str) -> String {
    format!("line {line}, column {col}: [{code}] {what}")
}

fn meaning(code: &str) -> &'static str {
    match code {
        "L0001" => "the string opened here is never closed",
        "L0002" | "L0003" => "the bracket opened here is never closed",
        "L0006" => "this closes no open bracket",
        "P0002" => "two words touch here: write a space between them, or `,` between entries",
        "P0003" => "this entry holds more than one value: write `,` between entries",
        "T0010" => "a value here has the wrong type",
        "E0007" | "E0008" => "this field is written twice",
        "E0009" => "a value here has a redirect or a `|`",
        "T0071" => "this variable is not defined",
        _ if code.starts_with('T') => "this does not type-check",
        _ if code.starts_with('U') => "the module used here cannot be loaded",
        _ => "this is not valid ral",
    }
}

/// `(error, hint, reset)`; empty strings when colour is off.
pub(crate) fn palette() -> (&'static str, &'static str, &'static str) {
    if stderr_color() {
        (BOLD_RED, BOLD_CYAN, RESET)
    } else {
        ("", "", "")
    }
}

impl Report {
    /// Drawn into `src`, which `at` and `also` index; with no `at`, the
    /// one-liner.
    pub fn render(&self, src: &Source) -> String {
        let Some(at) = &self.at else {
            return self.plain();
        };
        let name = &**src.name();
        if src.as_str().is_empty() {
            return format!("{name}:1:1: {}", self.plain());
        }
        let label = |l: &Label, color| {
            ariadne::Label::new((name, caret(src, l.span)))
                .with_message(&l.text)
                .with_color(color)
        };
        let mut report = ariadne::Report::build(ReportKind::Error, (name, caret(src, at.span)))
            .with_config(
                Config::default()
                    .with_color(stderr_color())
                    .with_index_type(IndexType::Byte),
            )
            .with_message(&self.message);
        let mut labels = vec![(at, Color::Red)];
        labels.extend(self.also.as_ref().map(|also| (also, Color::Yellow)));
        // In source order, or `ariadne` starts a new excerpt at each step back.
        labels.sort_by_key(|(label, _)| label.span.map_or(u32::MAX, |span| span.start));
        for (at, color) in labels {
            report = report.with_label(label(at, color));
        }
        if let Some(code) = self.code {
            report = report.with_code(code);
        }
        if let Some(hint) = &self.hint {
            report = report.with_help(hint);
        }
        let mut buf = Vec::new();
        let _ = report
            .finish()
            .write((name, ariadne::Source::from(src.as_str())), &mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// The spanless one-liner.
    pub fn plain(&self) -> String {
        let (head, cyan, reset) = palette();
        let mut out = String::new();
        let _ = match self.code {
            Some(c) => writeln!(out, "{head}[{c}] Error{reset}: {}", self.message),
            None => writeln!(out, "{head}Error{reset}: {}", self.message),
        };
        if let Some(h) = &self.hint {
            let _ = writeln!(out, "  {cyan}help{reset}: {h}");
        }
        out
    }
}

/// The bytes a caret underlines: `span` widened to one whole char where it is
/// empty, the last char at the end of the input.  Ariadne drops a label that
/// is out of range or empty; truly empty sources bypass its drawer.
fn caret(src: &Source, span: Option<Span>) -> Range<usize> {
    let text = src.as_str();
    let (start, end) = span.map_or((text.len(), text.len()), |s| {
        (s.start as usize, s.end as usize)
    });
    let start = text.floor_char_boundary(start);
    let end = text.ceil_char_boundary(end.max(start));
    match (start < end, start < text.len()) {
        (true, _) => start..end,
        (false, true) => start..text.ceil_char_boundary(start + 1),
        (false, false) => text.floor_char_boundary(start.saturating_sub(1))..start,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{FileId, SourceOrigin};

    #[test]
    fn an_unquoted_rejection_tells_of_the_module_that_failed() {
        let rejection = |code, nested| Rejection {
            source: Source::from_text(SourceOrigin::named("secret"), "secret"),
            reports: vec![Report {
                code: Some(code),
                message: "secret".into(),
                at: None,
                also: None,
                hint: None,
            }],
            nested,
        };
        let said = rejection("U0002", Some(Box::new(rejection("L0001", None)))).unquoted();
        assert!(
            said.contains("[L0001]") && !said.contains("secret"),
            "{said}"
        );
    }

    #[test]
    fn empty_labelled_source_renders_its_location_message_and_help() {
        let source = Source::from_text(SourceOrigin::named("empty-file"), "");
        let report = Report {
            code: Some("T0081"),
            message: "missing required keys".into(),
            at: Some(Label {
                span: Some(Span::point(FileId(0), 0)),
                text: "missing keys".into(),
            }),
            also: None,
            hint: Some("write the required keys".into()),
        };
        assert_eq!(
            report.render(&source),
            format!("empty-file:1:1: {}", report.plain())
        );
        let spanless = Report { at: None, ..report };
        assert_eq!(spanless.render(&source), spanless.plain());
    }

    #[test]
    fn caret_width_is_the_span_for_multibyte() {
        let src = Source::from_text(SourceOrigin::Virtual("t".into()), "café bar");
        assert_eq!(caret(&src, Some(Span::new(FileId::DUMMY, 0, 5))), 0..5);
    }

    #[test]
    fn empty_and_eof_carets_widen_to_a_char() {
        let src = Source::from_text(SourceOrigin::Virtual("t".into()), "aé");
        assert_eq!(caret(&src, Some(Span::point(FileId::DUMMY, 0))), 0..1);
        assert_eq!(caret(&src, Some(Span::point(FileId::DUMMY, 1))), 1..3);
        assert_eq!(caret(&src, None), 1..3);
        assert_eq!(
            caret(&Source::from_text(src.origin().clone(), ""), None),
            0..0
        );
    }
}
