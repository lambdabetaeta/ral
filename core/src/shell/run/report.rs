//! Project a [`RunReport`] into a protocol [`Report`], rendering diagnostics
//! against the engine's source registry.

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::{Ending, InvalidCause, Reason};
use crate::protocol::{Ran, Report};
use crate::shell::run::{RunReport, spanless};
use crate::shell::runtime::{End, Error, Shell};
use std::convert::identity;

/// A report lost after evaluation may already have started.
#[cfg(unix)]
pub(crate) enum ReportFault {
    WorkerPanicked,
    Unencodable(crate::fact::FrameTooLarge),
}

impl RunReport {
    /// Convert results to first-order values and render diagnostics.
    pub(crate) fn into_report(self, shell: &Shell) -> Report {
        match self {
            Self::Static { diagnostics, trail } => {
                let (rendered, status) = diagnostics.render(shell.exit_hints());
                Report::Static {
                    rendered,
                    status,
                    trail: trail.into_iter().map(Datum::encode).collect(),
                }
            }
            Self::Checked { trail } => Report::Checked {
                trail: trail.into_iter().map(Datum::encode).collect(),
            },
            Self::Ran {
                ending,
                base,
                compact,
                captured,
                trail,
            } => {
                let ending = match ending {
                    End::Ok(value) => FOValue::try_from(&value)
                        .map_err(|error| {
                            let mut error = Error::invalid("run", InvalidCause::NonData(error));
                            error.provenance = Some(base);
                            error
                        })
                        .into(),
                    End::Err(error) => Ending::Err(error),
                    End::Exited(code) => Ending::Exited(code),
                    End::Stopped(stop) => Ending::Stopped(stop),
                    End::Panic(text) => Ending::Panic(text),
                };
                let rendered = ending.render(shell.sources(), compact, shell.exit_hints());
                let ending = ending.map(identity, |error| error.fact(shell), |stop| stop.cause);
                Report::Ran(Ran {
                    ending,
                    rendered,
                    single_command: compact.is_some(),
                    captured,
                    trail: trail.into_iter().map(Datum::encode).collect(),
                })
            }
        }
    }
}

impl Report {
    /// A refusal before evaluation, rendered as a static diagnostic.
    pub(crate) fn refused(reason: Reason) -> Self {
        let (rendered, status) = spanless(
            &Error::new(reason),
            &crate::shell::runtime::ExitHints::default(),
        );
        Self::Static {
            rendered,
            status,
            trail: Vec::new(),
        }
    }

    /// A report failure leaves the run's outcome unknown.
    #[cfg(unix)]
    pub(crate) fn faulted(fault: ReportFault) -> Self {
        let message = match fault {
            ReportFault::WorkerPanicked => "engine: dispatch panicked in the engine worker".into(),
            ReportFault::Unencodable(cause) => format!(
                "engine: run report could not be encoded: {}",
                cause.describe()
            ),
        };
        let rendered = crate::diagnostic::Report {
            code: Some("R0001"),
            message,
            at: None,
            also: None,
            hint: None,
        }
        .plain();
        Self::Faulted {
            rendered,
            status: std::num::NonZeroU8::MIN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Program, Run};
    use crate::shell::run::StaticDiagnostics;
    use crate::source::SourceOrigin;

    fn report(shell: &mut Shell, program: impl Into<Program>) -> Report {
        shell
            .run(Run::captured(program, SourceOrigin::named("<test>")))
            .into_report(shell)
    }

    #[test]
    fn a_wire_data_refusal_keeps_its_run_base_after_the_register_is_restored() {
        let mut shell = crate::test_helper::core_shell();
        let before = shell.local.audit.call_site().clone();
        let report = report(&mut shell, "return { return 1 }");
        assert_eq!(shell.local.audit.call_site(), &before);
        let Report::Ran(Ran {
            ending: Ending::Err(record),
            rendered,
            ..
        }) = report
        else {
            panic!("a block cannot cross the data boundary")
        };
        assert_eq!(record.frame(), "<test>");
        assert_eq!(record.site().script.as_ref(), "<test>");
        assert_eq!((record.site().line, record.site().col), (1, 1));
        assert!(rendered.contains("<test>"), "{rendered}");
    }

    /// The wire report for `ending`, that of a lone command.
    fn projected(ending: End) -> Ran {
        let shell = crate::test_helper::core_shell();
        let report = RunReport::Ran {
            ending,
            base: shell.local.audit.call_site().clone(),
            compact: Some(crate::source::FileId(0)),
            captured: None,
            trail: Vec::new(),
        };
        match report.into_report(&shell) {
            Report::Ran(ran) => ran,
            other => panic!("expected a run, got {other:?}"),
        }
    }

    /// A host prints the rendering verbatim, so it ends its own line.
    #[test]
    fn a_failure_and_a_panic_render_whole_and_an_exit_renders_nothing() {
        let error = Error::new(Reason::raised("boom")).with_hint("try harder");
        let failed = projected(End::Err(error));
        assert!(matches!(&failed.ending, Ending::Err(record) if record.describe() == "boom"));
        for part in ["error", "boom", "try harder"] {
            assert!(failed.rendered.contains(part), "{:?}", failed.rendered);
        }
        assert!(!failed.rendered.contains("exit status"));
        assert!(failed.rendered.ends_with('\n'));

        let panicked = projected(End::Panic("boom".into()));
        assert!(panicked.rendered.contains("run panicked: boom"));
        assert_eq!(Report::Ran(panicked).code(), crate::fact::PANIC_CODE);
        assert_eq!(projected(End::Exited(3)).rendered, "");
    }

    #[test]
    fn a_static_failure_is_reported_alike_by_a_run_and_a_check() {
        for (src, status, parts) in [
            ("let = ", 2, ["[P0001]", "<test>:1:5", "╰"]),
            (
                "$[1 + true]",
                1,
                ["[T0010]", "Integer doesn't match Bool", "Help:"],
            ),
        ] {
            let [run, check] =
                [Program::Source(src.into()), Program::Check(src.into())].map(|program| {
                    let mut shell = crate::test_helper::core_shell();
                    let before = shell.sources().next_id().0;
                    let report = report(&mut shell, program);
                    assert_eq!(shell.sources().next_id().0, before + 1, "{src:?}");
                    report
                });
            assert_eq!(run, check);
            let Report::Static {
                rendered,
                status: exit,
                ..
            } = run
            else {
                panic!("{src:?} must be refused before evaluation")
            };
            assert_eq!(exit.get(), status);
            for part in parts {
                assert!(rendered.contains(part), "{rendered}");
            }
        }
    }

    #[test]
    fn a_host_fault_renders_without_a_caret() {
        let hook = crate::fact::HookName::Session("x".into());
        let reason = Reason::State(Box::new(crate::fact::StateFailure::MissingHook(hook)));
        let expected = reason.describe().into_owned();
        let (rendered, status) = StaticDiagnostics::Host(Error::new(reason))
            .render(&crate::shell::runtime::ExitHints::default());
        assert_eq!(status.get(), 1);
        assert!(rendered.contains(&expected) && rendered.ends_with('\n'));
        assert!(!rendered.contains('╰'), "{rendered}");
    }
}
