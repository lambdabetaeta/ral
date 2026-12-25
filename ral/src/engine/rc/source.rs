//! Rc sourcing inside the boot hook: a value of the rc's type configures
//! the session. `exit` ends the session; any other failure is reported and
//! boot continues.

use ral_core::path::shown;
use ral_core::shell::load::{LoadError, Staged};
use ral_core::shell::runtime::{Break, Escape, Mooring, Settled};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::typecheck::Form;
use ral_core::{Shell, Value, View, err, io::terminal};
use std::path::Path;

use super::{RcPlan, rc};
use crate::protocol::rc::RcSettings;

/// What came of a refused rc.
const NOT_APPLIED: &str = "the rc was not applied; the shell started with defaults";

/// Why a startup file stopped.
#[derive(Debug)]
pub(in crate::engine) enum Stop {
    Exit(u8),
    Failed(String),
    /// Refused by the error.
    Refused(Box<LoadError>),
}

/// Source the rc, or keep defaults when it sets nothing.
pub(in crate::engine) fn source_rc_file(
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<RcSettings> {
    match rc() {
        Some((file, text)) => source_rc(file.path(), text, mooring, shell),
        None => Ok(RcSettings::default()),
    }
}

/// Source the rc `text`, read from `path`: [`apply_rc`], a failure reported
/// and the defaults kept.  `exit` ends the boot.
pub(crate) fn source_rc(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<RcSettings> {
    let applied = apply_rc(path, text, mooring, shell);
    or_default(applied, path, NOT_APPLIED, shell)
}

/// What a startup file gave; a failure is reported, a refusal with its `fate`,
/// and gives the default.  `exit` ends the boot.
pub(in crate::engine) fn or_default<T: Default>(
    given: Result<T, Stop>,
    path: &Path,
    fate: &str,
    shell: &Shell,
) -> Settled<T> {
    match given {
        Ok(given) => return Ok(given),
        Err(Stop::Exit(code)) => return Err(Break::Escape(Escape::Exit(code))),
        Err(Stop::Failed(msg)) => terminal::cmd_error("ral", &msg),
        Err(Stop::Refused(e)) => {
            err!("{}", e.render(shell.sources(), shell.exit_hints()));
            let why = match *e {
                LoadError::Compile { .. } => "skipped, since it does not compile",
                LoadError::Run(_) => "sourcing stopped at the error above",
            };
            terminal::cmd_error("ral", &format!("{}: {why}; {fate}", shown(path)));
        }
    }
    Ok(T::default())
}

/// Judge the rc's record, then commit it with the rc's `let`s.  A broken file
/// or a refused setting commits nothing.
fn apply_rc(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Result<RcSettings, Stop> {
    let (scope, rc) = evaluated(path, text, Form::Rc, mooring, shell)?;
    let View::Map(pairs) = rc.view() else {
        unreachable!("the rc's type is a record (SPEC §24.2)")
    };
    let plan =
        RcPlan::decode(pairs).map_err(|msg| Stop::Failed(format!("{}: {msg}", shown(path))))?;
    plan.apply(scope, shell)
        .map_err(|e| Stop::Failed(format!("{}: {e}", shown(path))))
}

/// Run a startup file against the live session and `form`'s type, its `let`s
/// staged.  The source keeps its native path and uses its shown path in
/// messages.
pub(in crate::engine) fn evaluated(
    path: &Path,
    text: String,
    form: Form,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Result<(Staged, Value), Stop> {
    let options = ral_core::typecheck::table::declared(form);
    let file = SourceFile::new(path).map_err(|e| Stop::Failed(e.to_string()))?;
    let src = ral_core::source::normalize_source_text(text);
    let origin = SourceOrigin::File(file);
    ral_core::shell::load::stage_session(mooring, shell, &src, &origin, Some(options)).map_err(
        |e| match e {
            LoadError::Compile { .. } | LoadError::Run(Break::Error(_)) => {
                Stop::Refused(Box::new(e))
            }
            LoadError::Run(Break::Escape(Escape::Exit(code))) => Stop::Exit(code),
            LoadError::Run(Break::Escape(stop @ Escape::Stopped(_))) => {
                Stop::Failed(format!("{}: {stop}", shown(path)))
            }
        },
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::protocol::STARTUP_HOOK;
    use ral_core::shell::runtime::HookName;
    use ral_core::test_helper::rc_source;

    /// The rc `src`, applied to a booted shell: the outcome, and whether the
    /// shell holds the rc's `rc-began` and its startup hook.
    fn applied(src: &str) -> (Result<RcSettings, Stop>, [bool; 2]) {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = ral_core::shell::boot::boot_shell(
            ral_core::io::terminal::TerminalState::default(),
            &crate::PRELUDE,
            &ral_core::HostSurface::default(),
            ral_core::test_helper::process_cwd(),
        )
        .expect("a test host resolves its baseline");
        let path = dir.path().join("startup.ral");
        let outcome = apply_rc(&path, src.to_owned(), &Mooring::adrift(), &mut shell);
        let held = [
            shell.scope_lookup("rc-began").is_some(),
            shell.has_hook(&HookName::session(STARTUP_HOOK)),
        ];
        (outcome, held)
    }

    /// An rc of a `let`, the phrase `before` its tail, a startup hook and
    /// `overrides`.
    fn rc_with(before: &str, overrides: &[(&str, &str)]) -> String {
        let keys = [&[("startup", "`set { return () }")], overrides].concat();
        format!("let rc-began = true\n{before}\n{}", rc_source(&keys))
    }

    /// Refused by its type, by its own run or by the value of a setting, an rc
    /// commits nothing.
    #[test]
    fn a_refused_rc_commits_no_let_or_setting() {
        let purple = "[value-prefix: `inherit, value-color: `set 'purple']";
        for (src, as_expected) in [
            (
                rc_with("", &[("edit-mode", "$[42]")]),
                (|stop| {
                    matches!(stop, Stop::Refused(e)
                        if matches!(**e, LoadError::Compile { .. }))
                }) as fn(&Stop) -> bool,
            ),
            (rc_with("exit 23", &[]), |stop| {
                matches!(stop, Stop::Exit(23))
            }),
            (
                rc_with("fail [status: 1, message: 'rc failed']", &[]),
                |stop| {
                    matches!(stop, Stop::Refused(e)
                    if matches!(&**e, LoadError::Run(Break::Error(e)) if e.describe().contains("rc failed")))
                },
            ),
            (
                rc_with("", &[("theme", purple)]),
                |stop| matches!(stop, Stop::Failed(why) if why.contains("value-color")),
            ),
        ] {
            let (outcome, held) = applied(&src);
            let stop = outcome.err().unwrap_or_else(|| panic!("accepted: {src}"));
            assert!(as_expected(&stop), "{src}: {stop:?}");
            assert_eq!(held, [false; 2], "{src}");
        }
    }

    #[test]
    fn an_applied_rc_publishes_its_lets_with_its_settings() {
        let (outcome, held) = applied(&rc_with("", &[]));
        assert!(outcome.is_ok_and(|settings| settings.startup));
        assert_eq!(held, [true, true]);
    }
}
