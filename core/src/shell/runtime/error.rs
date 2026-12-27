//! The rendering of a runtime error, and its minting as a record.

use super::ExitHints;
use super::flow::{Break, Escape, Stop};
use crate::diagnostic::{Label, Report, palette};
use crate::error::{Error, Place, Provenance, Unwound, under_context};
use crate::fact::{Ending, Failure, FailureCode, Reason, WitnessSite, witnessed};
use crate::process::CancelCause;
use crate::source::{FileId, SourceDb};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::num::NonZeroU8;

mod record;
pub use record::{exit_case, outcome_value};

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
    /// Compact only when the error stayed inside `compact_root`'s file, the id
    /// of an input that compiled to a single command.
    ///
    /// Shape alone will not do: `boom` at the prompt is one command, but as an
    /// installed handler its error lives in the rc, where only a caret can point.
    ///
    /// Always ends in `\n`.  A caller that hands it straight to a sink
    /// expecting a trailing newline (`eprint!`, `write_all`, a protocol payload)
    /// keeps it as is; one that stores it for a later `println!`/`eprintln!`
    /// must `trim_end()` first, or that newline doubles.
    pub fn render(
        &self,
        db: &SourceDb,
        compact_root: Option<FileId>,
        exit_hints: &ExitHints,
    ) -> String {
        render(&self.diagnosis(exit_hints), db, compact_root)
    }

    pub fn compact(&self, exit_hints: &ExitHints) -> String {
        let diagnosis = self.diagnosis(exit_hints);
        let (message, notes) = diagnosis.compose(None);
        diagnosis.compact(&message, &notes)
    }

    /// The report's words, uncoloured and unlaid: the message line under its
    /// context, then its notes.  For a host's log or a command line's last
    /// word, where no session renders.
    #[must_use]
    pub fn plain(&self) -> String {
        let (mut out, notes) = self.diagnosis(&ExitHints::default()).compose(None);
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
            &SourceDb::default(),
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
    witness: Option<&'a Place>,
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
    pub(crate) fn render(&self, db: &SourceDb, exit_hints: &ExitHints) -> String {
        match self {
            Self::Error(error) => error.render(db, None, exit_hints),
            Self::Escape(Escape::Exit(code)) => format!("exit {code}\n"),
            Self::Escape(Escape::Stopped(stop)) => render(&stop.diagnosis(), db, None),
        }
    }
}

impl<V> Ending<V, Error, Stop> {
    /// Values, exits and reader-gone stops render silently.
    pub fn render(
        &self,
        db: &SourceDb,
        compact_root: Option<FileId>,
        exit_hints: &ExitHints,
    ) -> String {
        match self {
            Self::Ok(_) | Self::Exited(_) => String::new(),
            Self::Err(error) => render(&error.diagnosis(exit_hints), db, compact_root),
            Self::Stopped(stop) if stop.cause == CancelCause::ReaderGone => String::new(),
            Self::Stopped(stop) => render(&stop.diagnosis(), db, compact_root),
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
                db,
                None,
            ),
        }
    }
}

/// Render the witness as a line number if it shares the live `FileId` at `at`.
fn resolve_witness(
    at: Option<&Place>,
    witness: Option<&Place>,
    db: Option<&SourceDb>,
) -> Option<WitnessSite> {
    let witness = witness?;
    let site = match witness {
        Place::Live(span) => db?.site(*span)?,
        Place::Resolved(site) => (**site).clone(),
    };
    let same_source = matches!(
        (at, witness),
        (Some(Place::Live(a)), Place::Live(b)) if a.file == b.file
    );
    Some(if same_source {
        WitnessSite::Line(u64::from(site.line).into())
    } else {
        WitnessSite::At(site)
    })
}

fn render(d: &Diagnosis<'_>, db: &SourceDb, compact_root: Option<FileId>) -> String {
    let (message, notes) = d.compose(Some(db));
    let stays_in = |root| {
        d.at.and_then(Provenance::span)
            .is_none_or(|span| span.file == root)
    };
    if compact_root.is_some_and(stays_in) {
        d.compact(&message, &notes)
    } else {
        d.draw(db, &message, &notes)
    }
}

impl Diagnosis<'_> {
    /// The words of a diagnosis before layout: the message under its context
    /// and resolved site, and the notes under it.
    fn compose(&self, db: Option<&SourceDb>) -> (String, Vec<String>) {
        let witness = resolve_witness(
            self.at.map(|provenance| &provenance.place),
            self.witness,
            db,
        );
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

    fn draw(&self, db: &SourceDb, message: &str, notes: &[String]) -> String {
        let label = |span, text: &str| Label {
            span: Some(span),
            text: text.into(),
        };
        let resolved = self
            .at
            .and_then(Provenance::span)
            .and_then(|sp| Some((sp, db.get(sp.file)?)));
        let report = |at, also| Report {
            code: Some("R0001"),
            message: message.to_owned(),
            at,
            also,
            hint: (!notes.is_empty()).then(|| notes.join("\n\n")),
        };
        if let Some((sp, src)) = resolved {
            report(
                Some(label(sp, "here")),
                self.witness
                    .and_then(Place::span)
                    .filter(|w| w.file == sp.file)
                    .map(|w| label(w, "the use this script makes of it")),
            )
            .render(src)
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
    use crate::source::{CallSite, Source, SourceOrigin, Span};

    fn register(db: &mut SourceDb, name: &str, text: &str) -> FileId {
        db.register(Source::from_text(SourceOrigin::named(name), text))
    }

    fn boom(at: Option<Span>, witness: Option<Span>) -> Error {
        let mut error =
            Error::new(Reason::raised(std::num::NonZeroU8::MIN, "boom")).with_witness(witness);
        error.provenance = at.map(|span| Provenance::live("fail", span));
        error
    }

    fn render(error: &Error, db: &SourceDb, compact: Option<FileId>) -> String {
        crate::io::ansi::strip(&error.render(db, compact, &ExitHints::default()))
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
        assert_eq!(
            end.render(&SourceDb::default(), None, &ExitHints::default()),
            ""
        );
    }

    /// A caret is drawn into the source its span names, and into none if that
    /// is not at hand.
    #[test]
    fn a_caret_is_drawn_in_the_source_its_span_names() {
        let mut db = SourceDb::default();
        register(&mut db, "main.ral", "use 'mod.ral'\n");
        let module = register(
            &mut db,
            "mod.ral",
            "let a = 1\nfail [status: 1, message: 'kaboom']\n",
        );
        let drawn = render(&boom(Some(Span::new(module, 10, 14)), None), &db, None);
        in_order(
            &drawn,
            &[
                "R0001",
                "mod.ral:2:1",
                "fail [status: 1, message: 'kaboom']",
            ],
        );
        assert!(!drawn.contains("main.ral"), "{drawn}");
        let lost = render(&boom(Some(Span::new(FileId::DUMMY, 2, 6)), None), &db, None);
        in_order(&lost, &["R0001", "boom"]);
        assert!(!lost.contains("here"), "{lost}");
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
            &unwound.render(shell.sources(), None, &ExitHints::default()),
            &["412 bytes written", "later steps"],
        );
        let hinted = unwound
            .with_hint("first site")
            .with_hint("second site")
            .with_context("inner")
            .with_context("outer");
        for report in [
            hinted.render(shell.sources(), None, &exit_hints),
            hinted.compact(&exit_hints),
        ] {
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
    /// file, and by its place in any other, even one of the same name; a use
    /// in no known file is not cited. The bare reason never cites it.
    #[test]
    fn a_witness_is_cited_relative_to_the_failures_file() {
        let mut shell = crate::test_helper::core_shell();
        let here = register(&mut shell.session.sources, "<stdin>", "bind\nuse\n");
        let twin = register(&mut shell.session.sources, "<stdin>", "other\nuse\n");
        let at = Some(Span::new(here, 0, 4));
        let place = WitnessSite::At(CallSite {
            script: "<stdin>".into(),
            line: 2,
            col: 1,
        });
        for (used, cited, said) in [
            (
                Span::new(here, 5, 8),
                Some(WitnessSite::Line(2u64.into())),
                "boom, line 2",
            ),
            (
                Span::new(twin, 6, 9),
                Some(place),
                "boom, use at \"<stdin>\":2:1",
            ),
            (Span::new(FileId::DUMMY, 0, 1), None, "boom"),
        ] {
            let error = boom(at, Some(used)).with_context("context");
            let fact = error.fact(&shell);
            assert_eq!(fact.witness(), cited.as_ref());
            assert_eq!((&*fact.to_string(), &*fact.record().message), (said, said));
            assert_eq!(ErrorFact::decode(&fact.clone().encode()).unwrap(), fact);
            assert_eq!(error.describe(), "boom");
            for compact in [None, Some(here)] {
                let report = render(&error, shell.sources(), compact);
                in_order(&report, &[&format!("context: {said}")]);
                assert_eq!(
                    report.contains("the use this script makes of it"),
                    compact.is_none() && used.file == here,
                    "{report}"
                );
            }
            for sourceless in [
                error.plain(),
                error.compact(&ExitHints::default()),
                error.render_spanless(&ExitHints::default()),
                render(&error, &SourceDb::default(), None),
            ] {
                assert!(
                    !sourceless.contains("line 2") && !sourceless.contains("use at"),
                    "{sourceless}"
                );
            }
        }
    }
}
