//! The boot request and its answer, and the tags and root config the two
//! engine definitions are named by.

use super::BOOT_HOOK;
use super::rc::RcSettings;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::Datum as _;
use ral_core::environ::EnvVars;
use ral_core::path::{Resolver, is_absolute, shown, utf8};
use ral_core::protocol::{Ending, Program, Ran, Report};
use ral_core::record;
use ral_core::shell::runtime::HookName;
use ral_core::{err, errln};
use std::path::PathBuf;

pub(crate) const REPL: &str = "repl";
pub(crate) const BATCH: &str = "batch";

/// The `batch` definition's `FreshSession.config`.
pub(crate) struct BatchConfig {
    pub(crate) args: Vec<String>,
}

record!(BatchConfig { args: "args" });

/// What the boot hook answers: the rc's settings, or a refused capability
/// profile.
pub(crate) enum BootAnswer {
    Settled(RcSettings),
    CapabilitiesRefused(String),
}

ral_core::variant!(typed BootAnswer {
    Settled(RcSettings): "settled",
    CapabilitiesRefused(String): "capabilities-refused",
});

/// What a front-end asks of its boot. Batch sources no startup files.
pub(crate) struct Boot {
    pub(crate) no_rc: bool,
    pub(crate) recursion_limit: Option<usize>,
    /// The `--capabilities` profiles, each the native spelling of an
    /// absolute path ([`Self::profiles`]).
    pub(crate) capabilities: Vec<String>,
}

record!(Boot {
    no_rc: "no-rc",
    recursion_limit: "recursion-limit",
    capabilities: "capabilities",
});

impl Boot {
    /// The `--capabilities` profiles as the record carries them: each path
    /// anchored at the invocation cwd and spelled natively, which the boot hook
    /// lifts back unchanged.
    ///
    /// A relative argument names a file beside the user who typed it, and the
    /// rc and earlier profiles run before a profile loads and may `cd`, so the
    /// argument is anchored here, before any of them runs: the shell's cwd at
    /// load time is not the one the user meant.  The invocation cwd is the
    /// process's own, which ral never moves.  The record is text, so a path
    /// that is not UTF-8 cannot board it.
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
                            "ral: --capabilities: {} cannot be anchored: the working \
                             directory is unavailable",
                            shown(path)
                        ));
                    }
                };
                utf8(&anchored)
                    .map(str::to_owned)
                    .map_err(|e| format!("ral: --capabilities: {e}, so it cannot name a profile"))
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

/// Decode the boot answer; only the host chooses capability refusals' exit 2.
pub(crate) fn settle(report: Result<Report, Disconnect>) -> Result<RcSettings, u8> {
    let report = match report {
        Ok(report) => report,
        Err(cause) => {
            errln!("ral: {cause}");
            return Err(1);
        }
    };
    let code = report.code();
    match report {
        Report::Checked { .. } => {
            errln!("ral: expected a boot result, received a check report");
            Err(1)
        }
        Report::Ran(Ran {
            ending: Ending::Ok(value),
            ..
        }) => match BootAnswer::decode(&value) {
            Ok(BootAnswer::Settled(settings)) => Ok(settings),
            Ok(BootAnswer::CapabilitiesRefused(diagnostic)) => {
                err!("{diagnostic}");
                Err(2)
            }
            Err(e) => {
                errln!("ral: the boot hook answered a result this front-end cannot read: {e}");
                Err(1)
            }
        },
        Report::Ran(Ran {
            ending: Ending::Exited(_),
            ..
        }) => Err(code),
        Report::Static { rendered, .. }
        | Report::Faulted { rendered, .. }
        | Report::Ran(Ran { rendered, .. }) => {
            err!("{rendered}");
            Err(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(answer: BootAnswer) -> Report {
        Report::Ran(Ran {
            ending: Ending::Ok(answer.encode()),
            rendered: String::new(),
            single_command: false,
            captured: None,
            trail: Vec::new(),
        })
    }

    #[test]
    fn settle_decodes_the_boot_sum_and_chooses_two_only_for_capability_refusals() {
        assert!(settle(Ok(report(BootAnswer::Settled(RcSettings::default())))).is_ok());
        assert!(matches!(
            settle(Ok(report(BootAnswer::CapabilitiesRefused(
                "refused\n".into()
            )))),
            Err(2)
        ));
        let report = Report::Ran(Ran {
            ending: Ending::Err(ral_core::fact::ErrorFact::new(
                ral_core::fact::Reason::raised("rc failed"),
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
        assert!(matches!(settle(Ok(report)), Err(1)));
    }

    #[test]
    fn a_check_report_is_not_a_boot_result() {
        assert!(matches!(
            settle(Ok(Report::Checked { trail: Vec::new() })),
            Err(1)
        ));
    }
}
