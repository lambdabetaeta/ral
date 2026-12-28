//! The rendering of a runtime error, and its minting as a record.

use super::ExitHints;
use super::flow::{Break, Escape, Stop};
use crate::diagnostic::{Label, Report, palette};
use crate::error::{Error, Place, Provenance, Unwound, under_context};
use crate::fact::{Ending, Failure, FailureCode, Reason, WitnessSite, witnessed};
use crate::process::CancelCause;
use crate::source::{Passage, Source};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::num::NonZeroU8;
use std::sync::{Arc, Weak};

mod record;
pub use record::exit_case;

/// Said the same way wherever a block is sequenced: a phrase list
/// (`evaluator::run_phrases`) and a `Bind` chain (`evaluator::machine`).
const ABANDONED_TAIL_HINT: &str = "later steps in this block did not run; if a \
                                   step's exit status is an answer, list it in `tolerate`; if its \
                                   failure should not stop the rest, wrap the step in `attempt`";

/// Intrinsic advice precedes the session's optional exit-table entry.
fn advice(reason: &Reason, exit_hints: &ExitHints) -> Vec<String> {
    let mut hints = reason.advice();
    if let Reason::Process(process) = reason
        && let Failure::Exited(code) = process.failure
        && let Some(hint) = exit_hints.lookup(&process.program, code)
    {
        hints.push(hint.to_owned());
    }
    hints
}

impl Error {
    /// Compact only when the error stayed inside `compact_root`, the text of an
    /// input that compiled to a single command.
    ///
    /// Shape alone will not do: `boom` at the prompt is one command, but as an
    /// installed handler its error lives in the rc, where only a caret can point.
    ///
    /// Always ends in `\n`.  A caller that hands it straight to a sink
    /// expecting a trailing newline (`eprint!`, `write_all`, a protocol payload)
    /// keeps it as is; one that stores it for a later `println!`/`eprintln!`
    /// must `trim_end()` first, or that newline doubles.
    pub fn render(&self, compact_root: Option<&Weak<Source>>, exit_hints: &ExitHints) -> String {
        render(&self.diagnosis(exit_hints), compact_root)
    }

    /// The report's words, uncoloured and unlaid: the message line under its
    /// context, then its notes.  For a host's log or a command line's last
    /// word, where no session renders.
    #[must_use]
    pub fn plain(&self) -> String {
        let (mut out, notes) = Diagnosis {
            witness: None,
            ..self.diagnosis(&ExitHints::default())
        }
        .compose();
        for hint in notes {
            out.push('\n');
            let _ = write!(out, "hint: {hint}");
        }
        out
    }

    /// A host refusal has no source location.
    pub(crate) fn render_spanless(&self, exit_hints: &ExitHints) -> String {
        render(
            &Diagnosis {
                at: None,
                witness: None,
                ..self.diagnosis(exit_hints)
            },
            None,
        )
    }

    fn diagnosis(&self, exit_hints: &ExitHints) -> Diagnosis<'_> {
        let contextual = self.hints().iter().map(|hint| Cow::Borrowed(&**hint));
        let intrinsic = advice(&self.reason, exit_hints).into_iter().map(Cow::Owned);
        let hints = if matches!(self.reason, Reason::Denied(_)) {
            intrinsic.chain(contextual).collect()
        } else {
            contextual.chain(intrinsic).collect()
        };
        Diagnosis {
            message: self.describe(),
            at: self.provenance.as_ref(),
            witness: self.witness(),
            hints,
            shown: matches!(self.reason, Reason::TimedOut | Reason::Cancelled)
                .then(|| self.failure_code()),
            context: self.context(),
            unwound: self.unwound(),
            spawn: matches!(
                self.reason.failure(),
                Some(Failure::NotFound | Failure::NotRunnable(_))
            ),
        }
    }
}

struct Diagnosis<'a> {
    message: String,
    at: Option<&'a Provenance>,
    witness: Option<&'a Passage>,
    hints: Vec<Cow<'a, str>>,
    shown: Option<NonZeroU8>,
    context: Option<&'a str>,
    unwound: Unwound,
    spawn: bool,
}

impl Stop {
    fn diagnosis(&self) -> Diagnosis<'_> {
        Diagnosis {
            message: self.cause.message().into(),
            at: self.at.as_ref(),
            witness: None,
            hints: Vec::new(),
            shown: Some(self.failure_code()),
            context: None,
            unwound: Unwound::default(),
            spawn: false,
        }
    }
}

impl Break {
    pub(crate) fn render(&self, exit_hints: &ExitHints) -> String {
        match self {
            Self::Error(error) => error.render(None, exit_hints),
            Self::Escape(Escape::Exit(code)) => format!("exit {code}\n"),
            Self::Escape(Escape::Stopped(stop)) => render(&stop.diagnosis(), None),
        }
    }
}

impl<V> Ending<V, Error, Stop> {
    /// Values, exits and reader-gone stops render silently.
    pub fn render(&self, compact_root: Option<&Weak<Source>>, exit_hints: &ExitHints) -> String {
        match self {
            Self::Ok(_) | Self::Exited(_) => String::new(),
            Self::Err(error) => render(&error.diagnosis(exit_hints), compact_root),
            Self::Stopped(stop) if stop.cause == CancelCause::ReaderGone => String::new(),
            Self::Stopped(stop) => render(&stop.diagnosis(), compact_root),
            Self::Panic(text) => render(
                &Diagnosis {
                    message: format!("run panicked: {text}"),
                    at: None,
                    witness: None,
                    hints: Vec::new(),
                    shown: None,
                    context: None,
                    unwound: Unwound::default(),
                    spawn: false,
                },
                None,
            ),
        }
    }
}

/// `witness`, if it lies in the text that `at` does.
fn beside<'a>(at: Option<&Provenance>, witness: Option<&'a Passage>) -> Option<&'a Passage> {
    let at = at.and_then(Provenance::at)?;
    witness.filter(|witness| Arc::ptr_eq(&witness.source, &at.source))
}

/// The witness as a line number if it is [`beside`] `at`.
fn resolve_witness(at: Option<&Provenance>, witness: Option<&Passage>) -> Option<WitnessSite> {
    let site = witness?.site();
    Some(if beside(at, witness).is_some() {
        WitnessSite::Line(u64::from(site.line).into())
    } else {
        WitnessSite::At(site)
    })
}

fn render(d: &Diagnosis<'_>, compact_root: Option<&Weak<Source>>) -> String {
    let (message, notes) = d.compose();
    let stays_in = |root: &Weak<Source>| {
        d.at.and_then(Provenance::at)
            .is_none_or(|at| Arc::as_ptr(&at.source) == root.as_ptr())
    };
    if compact_root.is_some_and(stays_in) {
        d.compact(&message, &notes)
    } else {
        d.draw(&message, &notes)
    }
}

impl Diagnosis<'_> {
    /// The words of a diagnosis before layout: the message under its context
    /// and resolved site, and the notes under it.
    fn compose(&self) -> (String, Vec<String>) {
        let witness = resolve_witness(self.at, self.witness);
        let intrinsic = witnessed(&self.message, witness.as_ref());
        let message = under_context(self.context, &intrinsic);
        let message = match self.at {
            Some(Provenance {
                place: Place::Resolved(site),
                ..
            }) => format!("{}:{}:{}: {message}", site.script, site.line, site.col),
            _ => message.into_owned(),
        };
        let mut notes = self
            .hints
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if self.unwound.discarded > 0 {
            let (bytes, were, them) = if self.unwound.discarded == 1 {
                ("byte", "was", "it")
            } else {
                ("bytes", "were", "them")
            };
            notes.push(format!(
                "{} {bytes} written to stdout before the failure {were} discarded with the value; run the command without `let` to see {them}, or use `audit` to keep its output",
                self.unwound.discarded,
            ));
        }
        if self.unwound.abandoned_tail && !self.spawn && self.hints.is_empty() {
            notes.push(ABANDONED_TAIL_HINT.into());
        }
        (message, notes)
    }

    fn draw(&self, message: &str, notes: &[String]) -> String {
        let label = |at: &Passage, text: &str| Label {
            span: Some(at.span),
            text: text.into(),
        };
        let report = |at, also| Report {
            code: "R0001",
            message: message.to_owned(),
            at,
            also,
            hint: (!notes.is_empty()).then(|| notes.join("\n\n")),
        };
        if let Some(at) = self.at.and_then(Provenance::at) {
            report(
                Some(label(at, "here")),
                beside(self.at, self.witness)
                    .map(|witness| label(witness, "the use this script makes of it")),
            )
            .render(&at.source)
        } else {
            report(None, None).plain()
        }
    }

    /// One line and its hints.
    fn compact(&self, message: &str, notes: &[String]) -> String {
        let (red, cyan, reset) = palette();
        let mut out = format!("{red}error{reset}: {message}");
        if let Some(code) = self.shown {
            let _ = write!(out, " (exit status {code})");
        }
        out.push('\n');
        for hint in notes {
            let _ = writeln!(out, "{cyan}hint{reset}: {hint}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum as _;
    use crate::fact::ErrorFact;
    use crate::shell::runtime::End;
    use crate::source::CallSite;
    use crate::test_helper::passage;

    fn boom(at: Option<Passage>, witness: Option<Passage>) -> Error {
        let mut error =
            Error::new(Reason::raised(std::num::NonZeroU8::MIN, "boom")).with_witness(witness);
        error.provenance = at.map(|at| Provenance::live("fail", at));
        error
    }

    fn render(error: &Error, compact: Option<&Weak<Source>>) -> String {
        crate::io::ansi::strip(&error.render(compact, &ExitHints::default()))
    }

    /// `needles` occur in `text` once each, in this order.
    #[track_caller]
    fn in_order(text: &str, needles: &[&str]) {
        let found: Vec<_> = needles.iter().map(|n| text.find(n)).collect();
        assert!(
            found.iter().all(Option::is_some) && found.is_sorted(),
            "{found:?}: {text}"
        );
        for needle in needles {
            assert_eq!(text.matches(needle).count(), 1, "{needle}: {text}");
        }
    }

    #[test]
    fn a_reader_gone_stop_renders_nothing() {
        let end = End::Stopped(Stop {
            cause: CancelCause::ReaderGone,
            owner: None,
            at: None,
        });
        assert_eq!(end.render(None, &ExitHints::default()), "");
    }

    /// A caret is drawn into the text the error holds, and none where it has
    /// coordinates alone.
    #[test]
    fn a_caret_is_drawn_in_the_text_the_error_holds() {
        let text = "let a = 1\nfail [status: 1, message: 'kaboom']\n";
        let at = passage("mod.ral", text, 10..14);
        let mut error = boom(None, None);
        error.provenance = Some(Provenance::resolved("fail", at.site()));
        let drawn = render(&boom(Some(at), None), None);
        in_order(
            &drawn,
            &[
                "R0001",
                "mod.ral:2:1",
                "fail [status: 1, message: 'kaboom']",
            ],
        );
        let bare = render(&error, None);
        in_order(&bare, &["R0001", "mod.ral:2:1: boom"]);
        assert!(!bare.contains("here"), "{bare}");
    }

    /// Hints come in order: the site's own, the exit table's, what was
    /// discarded, and, failing any other, what the failure abandoned. None is
    /// part of the record.
    #[test]
    fn notes_render_once_in_a_fixed_order_and_stay_out_of_the_record() {
        let shell = crate::test_helper::core_shell();
        let exit_hints = ExitHints::from_text("sh 3 the table's entry");
        let bare = Error::new(Reason::process("sh", Failure::Exited(3)));
        let record = bare.fact(&shell);
        let unwound = bare.discarded(200).discarded(212).abandoning_tail();
        in_order(
            &unwound.render(None, &ExitHints::default()),
            &["412 bytes written", "later steps"],
        );
        let hinted = unwound
            .with_hint("first site")
            .with_hint("second site")
            .with_context("inner")
            .with_context("outer");
        let single = Weak::new();
        for compact in [None, Some(&single)] {
            let report = hinted.render(compact, &exit_hints);
            let report = crate::io::ansi::strip(&report);
            let notes = [
                "outer: inner: ",
                "first site",
                "second site",
                "the table's entry",
                "412 bytes",
            ];
            in_order(&report, &notes);
            assert!(!report.contains("later steps"), "{report}");
        }
        assert_eq!(hinted.fact(&shell), record);
        assert_eq!(hinted.discarded(u32::MAX).unwound().discarded, u32::MAX);
    }

    /// A denial's own advice comes before the context its site adds; any
    /// other reason's comes after.
    #[test]
    fn only_a_denials_advice_precedes_its_sites_hints() {
        use crate::fact::{Denial, EvalFailure, SingleOrNested, Withholding};
        let withheld = Withholding::MissingAllowance(SingleOrNested::Nested);
        let denied = Reason::Denied(Box::new(Denial::exec_run("git".into(), false, withheld)));
        let missing = Reason::Evaluation(Box::new(EvalFailure::IndexBounds {
            index: 1usize.into(),
            length: 0usize.into(),
        }));
        for (reason, own_first) in [(denied, true), (missing, false)] {
            let own = reason.advice()[0].clone();
            let mut notes = [&*own, "the site's hint"];
            if !own_first {
                notes.reverse();
            }
            in_order(
                &Error::new(reason).with_hint("the site's hint").plain(),
                &notes,
            );
        }
    }

    /// The use that imposed a type is cited by its line in the failure's own
    /// file, and by its place in any other, even one of the same name. The bare
    /// reason never cites it.
    #[test]
    fn a_witness_is_cited_relative_to_the_failures_file() {
        let shell = crate::test_helper::core_shell();
        let at = passage("<stdin>", "bind\nuse\n", 0..4);
        let mut here = at.clone();
        here.span = passage("", "", 5..8).span;
        let twin = passage("<stdin>", "other\nuse\n", 6..9);
        let root = Arc::downgrade(&at.source);
        let place = WitnessSite::At(CallSite {
            script: "<stdin>".into(),
            line: 2,
            col: 1,
        });
        for (used, cited, said) in [
            (here, WitnessSite::Line(2u64.into()), "boom, line 2"),
            (twin, place, "boom, use at \"<stdin>\":2:1"),
        ] {
            let same = Arc::ptr_eq(&used.source, &at.source);
            let error = boom(Some(at.clone()), Some(used)).with_context("context");
            let fact = error.fact(&shell);
            assert_eq!(fact.witness(), Some(&cited));
            assert_eq!((&*fact.to_string(), &*fact.record().message), (said, said));
            assert_eq!(ErrorFact::decode(&fact.clone().encode()).unwrap(), fact);
            assert_eq!(error.describe(), "boom");
            for compact in [None, Some(&root)] {
                let report = render(&error, compact);
                in_order(&report, &[&format!("context: {said}")]);
                assert_eq!(
                    report.contains("the use this script makes of it"),
                    compact.is_none() && same,
                    "{report}"
                );
            }
            for sourceless in [error.plain(), error.render_spanless(&ExitHints::default())] {
                assert!(
                    !sourceless.contains("line 2") && !sourceless.contains("use at"),
                    "{sourceless}"
                );
            }
        }
    }
}
