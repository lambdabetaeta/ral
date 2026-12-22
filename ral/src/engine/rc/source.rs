//! Rc sourcing inside the boot hook: a value of the rc's type configures
//! the session. `exit` ends the session; any other failure is reported and
//! boot continues.

use ral_core::path::shown;
use ral_core::shell::load::{LoadError, Staged};
use ral_core::shell::runtime::{Break, Escape, Mooring, Settled};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{Shell, Value, View, io::terminal};
use std::path::Path;

use super::super::install;
use super::super::report_failed_load;
use super::{RcPlan, rc};
use crate::protocol::rc::RcSettings;

/// What came of a refused rc.
const NOT_APPLIED: &str = "the rc was not applied; the shell started with defaults";

/// Why a startup file stopped.
#[derive(Debug)]
enum Stop {
    Exit(u8),
    Failed(String),
    /// Refused by the error, reported with what came of the rc.
    Refused(Box<LoadError>, &'static str),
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
    match apply_rc(path, text, mooring, shell) {
        Ok(settings) => Ok(settings),
        Err(Stop::Exit(code)) => Err(Break::Escape(Escape::Exit(code))),
        Err(Stop::Failed(msg)) => {
            terminal::cmd_error("ral", &msg);
            Ok(RcSettings::default())
        }
        Err(Stop::Refused(e, fate)) => {
            report_failed_load(shell, &shown(path), &e, Some(fate));
            Ok(RcSettings::default())
        }
    }
}

/// Judge the rc's record and its plugins' manifests, then commit them with
/// the rc's `let`s.  A broken file, a refused setting or a refused manifest
/// commits nothing.
fn apply_rc(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Result<RcSettings, Stop> {
    let (scope, rc) = rc_config(path, text, mooring, shell)?;
    let View::Map(pairs) = rc.view() else {
        unreachable!("the rc's type is a record (SPEC §15.3)")
    };
    let plan =
        RcPlan::decode(pairs).map_err(|msg| Stop::Failed(format!("{}: {msg}", shown(path))))?;
    let Some(View::List(manifests)) = pairs.get("plugins").map(Value::view) else {
        unreachable!("the rc's type holds a list of manifests (SPEC §15.3)")
    };
    let plugins = install::vet(manifests, &plan.handlers, shell)
        .map_err(|e| Stop::Refused(Box::new(e.into()), NOT_APPLIED))?;
    plan.apply(scope, plugins, mooring, shell)
        .map_err(|b| match b {
            Break::Escape(Escape::Exit(code)) => Stop::Exit(code),
            halt => Stop::Failed(format!("{}: {halt}", shown(path))),
        })
}

/// Run the rc against the live session and the rc's type, its `let`s
/// staged.  The source keeps its native path and uses its shown path in
/// messages.
fn rc_config(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Result<(Staged, Value), Stop> {
    let options = ral_core::typecheck::table::declared(ral_core::typecheck::Form::Rc);
    let file = SourceFile::new(path).map_err(|e| Stop::Failed(e.to_string()))?;
    let src = ral_core::source::normalize_source_text(text);
    let origin = SourceOrigin::File(file);
    ral_core::shell::load::stage_session(mooring, shell, &src, &origin, Some(options)).map_err(
        |e| match e {
            LoadError::Compile { .. } | LoadError::Run(Break::Error(_)) => Stop::Refused(
                Box::new(e),
                "sourcing stopped at the error above, so the rc was not applied; \
                 the shell started with defaults",
            ),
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

    /// The rc `src`, applied to a booted shell: the outcome, and what of the
    /// rc's `rc-began`, its startup hook and its plugin `p` the shell holds.
    fn applied(src: &str) -> (Result<RcSettings, Stop>, [bool; 3]) {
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
            shell.has_hook(&HookName::plugin("p", "chpwd")),
        ];
        (outcome, held)
    }

    /// An rc of a `let`, the phrase `before` its tail, a startup hook and
    /// `overrides`.
    fn rc_with(before: &str, overrides: &[(&str, &str)]) -> String {
        let keys = [&[("startup", "`set { return () }")], overrides].concat();
        format!("let rc-began = true\n{before}\n{}", rc_source(&keys))
    }

    /// Refused by its type, by its own run, by the value of a setting or by a
    /// manifest, an rc commits nothing.
    #[test]
    fn a_refused_rc_commits_no_let_setting_or_plugin() {
        let hook = "`chpwd { |_e| return () }";
        let twice = format!("[[name: p, handlers: [:], hooks: [{hook}, {hook}], keybindings: []]]");
        let purple = "[value-prefix: `inherit, value-color: `set 'purple']";
        for (src, as_expected) in [
            (
                rc_with("", &[("edit-mode", "42")]),
                (|stop| {
                    matches!(stop, Stop::Refused(e, _)
                        if matches!(**e, LoadError::Compile { .. }))
                }) as fn(&Stop) -> bool,
            ),
            (rc_with("exit 23", &[]), |stop| {
                matches!(stop, Stop::Exit(23))
            }),
            (rc_with("fail 'rc failed'", &[]), |stop| {
                matches!(stop, Stop::Refused(e, _)
                    if matches!(&**e, LoadError::Run(Break::Error(e)) if e.describe().contains("rc failed")))
            }),
            (
                rc_with("", &[("theme", purple)]),
                |stop| matches!(stop, Stop::Failed(why) if why.contains("value-color")),
            ),
            (rc_with("", &[("plugins", &twice)]), |stop| {
                matches!(stop, Stop::Refused(_, NOT_APPLIED))
            }),
        ] {
            let (outcome, held) = applied(&src);
            let stop = outcome.err().unwrap_or_else(|| panic!("accepted: {src}"));
            assert!(as_expected(&stop), "{src}: {stop:?}");
            assert_eq!(held, [false; 3], "{src}");
        }
    }

    #[test]
    fn an_applied_rc_publishes_its_lets_with_its_settings() {
        let (outcome, held) = applied(&rc_with("", &[]));
        assert!(outcome.is_ok_and(|settings| settings.startup));
        assert_eq!(held, [true, true, false]);
    }
}
