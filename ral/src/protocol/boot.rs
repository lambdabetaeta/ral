//! Boot requests, answers, and engine definition tags.

use super::BOOT_HOOK;
use super::rc::RcSettings;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::Datum;
use ral_core::environ::EnvVars;
use ral_core::fact::OWN_FAILURE;
use ral_core::io::{Sink, say};
use ral_core::path::{Resolver, is_absolute, shown, utf8};
use ral_core::process::Scope;
use ral_core::protocol::{Ending, Program, Report, RunResult};
use ral_core::shell::runtime::HookName;
use ral_core::ty::Typed;
use std::path::PathBuf;
use std::process::ExitCode;

pub(crate) const REPL: &str = "repl";
pub(crate) const BATCH: &str = "batch";

/// What the boot hook answers: the rc's settings, or a refused capability
/// profile.
#[derive(Datum, Typed)]
pub(crate) enum BootAnswer {
    Settled(RcSettings),
    CapabilitiesRefused(String),
}

/// What a front-end asks of its boot. Batch sources no startup files.
#[derive(Datum)]
pub(crate) struct Boot {
    /// What the `args` builtin gives, in a profile too.
    pub(crate) args: Vec<String>,
    pub(crate) no_rc: bool,
    pub(crate) recursion_limit: Option<usize>,
    /// The `--capabilities` profiles, each the native spelling of an
    /// absolute path ([`Self::profiles`]).
    pub(crate) capabilities: Vec<String>,
}

impl Boot {
    /// Anchor profiles at the invocation cwd before the rc or an earlier
    /// profile can change the shell's cwd.
    ///
    /// # Errors
    /// The first path that is not UTF-8, or that is relative while the
    /// invocation cwd is unknown, named.
    pub(crate) fn profiles(paths: &[PathBuf]) -> Result<Vec<String>, String> {
        let cwd = ral_core::host::cwd();
        paths
            .iter()
            .map(|path| {
                let anchored = match &cwd {
                    Some(cwd) => Resolver::at(&EnvVars::new(), cwd).anchor(path).into_inner(),
                    None if is_absolute(path) => path.clone(),
                    None => {
                        return Err(format!(
                            "--capabilities: {} cannot be anchored: the working \
                             directory is unavailable",
                            shown(path)
                        ));
                    }
                };
                utf8(&anchored)
                    .map(str::to_owned)
                    .map_err(|e| format!("--capabilities: {e}, so it cannot name a profile"))
            })
            .collect()
    }

    pub(crate) fn program(self) -> Program {
        Program::Hook {
            name: HookName::session(BOOT_HOOK),
            args: vec![self.encode()],
        }
    }
}

/// Decode the boot answer, or say under `scope` why there is none and with what
/// status ral ends.
pub(crate) fn settle(
    report: Result<Report, Disconnect>,
    scope: &Scope,
) -> Result<RcSettings, ExitCode> {
    let code = report.as_ref().map_or(OWN_FAILURE.get(), Report::code);
    let (why, status) = match report {
        Err(cause) => (format!("ral: {cause}\n"), code),
        Ok(Report::Checked { .. }) => (
            "ral: expected a boot result, received a check report\n".into(),
            OWN_FAILURE.get(),
        ),
        Ok(Report::Ran(RunResult {
            ending: Ending::Ok(value),
            ..
        })) => match BootAnswer::decode(&value) {
            Ok(BootAnswer::Settled(settings)) => return Ok(settings),
            Ok(BootAnswer::CapabilitiesRefused(diagnostic)) => (diagnostic, OWN_FAILURE.get()),
            Err(e) => (
                format!("ral: the boot hook answered a result this front-end cannot read: {e}\n"),
                OWN_FAILURE.get(),
            ),
        },
        Ok(Report::Ran(RunResult {
            ending: Ending::Exited(_),
            ..
        })) => (String::new(), code),
        Ok(
            Report::Static { rendered, .. }
            | Report::Faulted { rendered, .. }
            | Report::Ran(RunResult { rendered, .. }),
        ) => (rendered, code),
    };
    say(scope, Sink::Stderr, &why);
    Err(ExitCode::from(status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::process::until_a_signal;

    fn settled(report: Report) -> Result<RcSettings, ExitCode> {
        settle(Ok(report), &until_a_signal())
    }

    fn report(answer: BootAnswer) -> Report {
        Report::Ran(RunResult {
            ending: Ending::Ok(answer.encode()),
            rendered: String::new(),
            single_command: false,
            captured: None,
            trail: Vec::new(),
        })
    }

    #[test]
    fn settle_decodes_the_boot_sum() {
        assert!(settled(report(BootAnswer::Settled(RcSettings::default()))).is_ok());
        assert!(matches!(
            settled(report(BootAnswer::CapabilitiesRefused("refused\n".into()))),
            Err(status) if status == ExitCode::from(OWN_FAILURE.get())
        ));
        let report = Report::Ran(RunResult {
            ending: Ending::Err(ral_core::fact::ErrorFact::new(
                ral_core::fact::Reason::raised(std::num::NonZeroU8::MIN, "rc failed"),
                "fail".into(),
                ral_core::source::CallSite {
                    script: "rc.ral".into(),
                    line: 1,
                    col: 1,
                },
            )),
            rendered: "rc failed\n".into(),
            single_command: false,
            captured: None,
            trail: Vec::new(),
        });
        assert!(matches!(settled(report), Err(status) if status == ExitCode::from(1)));
    }

    #[test]
    fn a_check_report_is_not_a_boot_result() {
        assert!(matches!(
            settled(Report::Checked { trail: Vec::new() }),
            Err(status) if status == ExitCode::from(OWN_FAILURE.get())
        ));
    }
}
