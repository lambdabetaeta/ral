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
    use crate::protocol::failure::{PluginFailure, PluginFailureRepeatedHook};
    use ral_core::test_helper::rc_source;

    /// Write `src` as a startup file, returning the tempdir (keeping the
    /// file alive) and its path.
    fn startup_file(src: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("startup.ral");
        std::fs::write(&path, src).unwrap();
        (dir, path)
    }

    fn booted_shell() -> Shell {
        ral_core::shell::boot::boot_shell(
            ral_core::io::terminal::TerminalState::default(),
            &crate::PRELUDE,
            &ral_core::HostSurface::default(),
            ral_core::test_helper::process_cwd(),
        )
        .expect("a test host resolves its baseline")
    }

    /// The rc `src`, applied to a booted shell: the outcome, and the shell.
    fn applied(src: &str) -> (Result<RcSettings, Stop>, Shell) {
        let (_dir, path) = startup_file(src);
        let mut shell = booted_shell();
        let outcome = apply_rc(&path, src.to_owned(), &Mooring::adrift(), &mut shell);
        (outcome, shell)
    }

    fn startup() -> ral_core::shell::runtime::HookName {
        ral_core::shell::runtime::HookName::session(crate::protocol::STARTUP_HOOK)
    }

    /// A statically refused rc is reported before it runs.
    #[test]
    fn a_statically_refused_rc_is_reported() {
        for src in ["", "let x = 1\n", &rc_source(&[("edit-mode", "42")])] {
            let (outcome, _) = applied(src);
            assert!(
                matches!(
                    &outcome,
                    Err(Stop::Refused(e, _)) if matches!(e.as_ref(), LoadError::Compile { .. })
                ),
                "{src}: {:?}",
                outcome.as_ref().err()
            );
        }
    }

    /// An rc stopping before its tail publishes none of its `let`s and
    /// commits nothing.
    #[test]
    fn rc_stopping_before_its_tail_propagates_without_decoding_or_applying() {
        for (head, exits) in [("exit 23", true), ("fail 'rc failed'", false)] {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("began");
            let src = format!(
                "let rc-began = true\necho ran > {}\n{head}\n{}",
                ral_core::syntax::quote_word(&shown(&marker)),
                rc_source(&[("startup", "`set { return () }")])
            );
            let (outcome, shell) = applied(&src);
            assert!(
                if exits {
                    matches!(outcome, Err(Stop::Exit(23)))
                } else {
                    matches!(
                        &outcome,
                        Err(Stop::Refused(e, _))
                            if matches!(
                                e.as_ref(),
                                LoadError::Run(Break::Error(err)) if err.describe().contains("rc failed")
                            )
                    )
                },
                "{:?}",
                outcome.as_ref().err()
            );
            assert!(marker.exists(), "the rc ran before stopping");
            assert!(shell.scope_lookup("rc-began").is_none());
            assert!(!shell.has_hook(&startup()));
        }
    }

    /// A manifest refused after the rc ran refuses the rc whole: its
    /// settings and its `let`s alike.
    #[test]
    fn a_refused_manifest_refuses_the_rc_before_any_commit() {
        let hook = "`chpwd { |_e| return () }";
        let manifest =
            format!("[name: p, handlers: [:], hooks: [{hook}, {hook}], keybindings: []]");
        let src = format!(
            "let rc-began = true\n{}",
            rc_source(&[
                ("startup", "`set { return () }"),
                ("plugins", &format!("[{manifest}]")),
            ])
        );
        let (outcome, shell) = applied(&src);
        let repeated = crate::protocol::manifest::refusal(PluginFailure::RepeatedHook(
            PluginFailureRepeatedHook {
                plugin: "p".into(),
                event: "chpwd".into(),
            },
        ));
        assert!(
            matches!(
                &outcome,
                Err(Stop::Refused(e, NOT_APPLIED))
                    if matches!(e.as_ref(), LoadError::Run(Break::Error(err)) if err.reason == repeated.reason)
            ),
            "{:?}",
            outcome.as_ref().err()
        );
        assert!(shell.scope_lookup("rc-began").is_none());
        assert!(!shell.has_hook(&startup()));
        assert!(!shell.has_hook(&ral_core::shell::runtime::HookName::plugin("p", "chpwd")));
    }

    /// An applied rc publishes its `let`s with its settings.
    #[test]
    fn an_applied_rc_publishes_its_lets() {
        let (outcome, shell) = applied(&format!(
            "let rc-began = true\n{}",
            rc_source(&[("startup", "`set { return () }")])
        ));
        assert!(outcome.is_ok_and(|settings| settings.startup));
        assert!(shell.scope_lookup("rc-began").is_some());
        assert!(shell.has_hook(&startup()));
    }
}
