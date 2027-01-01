//! Everything of this binary that runs on a `Shell`: the engine definitions a
//! session boots into (`repl` for the interactive session, `batch` for a
//! script), the boot native, rc sourcing, `plugins.ral`, the `_ed-*` builtins
//! and the external editor.
//!
//! The front-ends reach it only through [`ENGINE_DEFINITIONS`] and the protocol.

mod boot;
mod ed_builtins;
mod external_editor;
mod plugins;
mod rc;

#[cfg(test)]
pub(crate) use {ed_builtins::ED_BUILTINS, plugins::source_plugins, rc::source::source_rc};

use crate::protocol::boot::{BATCH, REPL};
use ral_core::Runtime;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::engine::EngineDefinition;
use ral_core::errln;
use ral_core::error::Error;
use ral_core::own::UserFile;
use ral_core::path::XdgKind;
use ral_core::protocol::{EngineSpec, FreshSession};
use ral_core::shell::boot::boot_runtime;
use ral_core::shell::runtime::ExitHints;

pub(crate) static ENGINE_DEFINITIONS: [EngineDefinition; 2] = [
    EngineDefinition {
        tag: REPL,
        runtime: repl_runtime,
        boot: boot_repl,
        named_profile: no_child_engines,
    },
    EngineDefinition {
        tag: BATCH,
        runtime: batch_runtime,
        boot: boot_batch,
        named_profile: no_child_engines,
    },
];

/// The REPL's builtins: batch builtins plus the `_ed-*` editor builtins.
fn repl_builtins() -> ral_core::Builtins {
    let mut builtins = batch_builtins();
    builtins.statics.push(ed_builtins::ED_BUILTINS);
    builtins
}

/// Batch builtins: core plus `watch` and `surface` (their docs say why
/// they are host-installed). `--check` boots the engine a run would, so
/// the two agree by construction.
fn batch_builtins() -> ral_core::Builtins {
    ral_core::Builtins {
        statics: vec![
            ral_core::shell::builtins::WATCH_BUILTIN,
            ral_core::shell::builtins::SURFACE_BUILTIN,
        ],
        captured: Vec::new(),
    }
}

/// The REPL's process half.
fn repl_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    boot_runtime(spec.terminal, &crate::PRELUDE, &repl_builtins())
}

/// Everything an interactive session is before rc.
fn boot_repl(_: &FreshSession, shell: &mut ral_core::Shell) -> Result<GrantStack, Error> {
    shell.set_exit_hints(load_exit_hints());
    shell.set_interactive(true);
    let terminal = ral_core::Value::from(shell.terminal().record());
    shell.set_var(
        "TERMINAL".into(),
        terminal,
        ral_core::io::terminal::TerminalState::scheme(),
    );
    external_editor::register(shell)?;
    boot::register(shell)?;
    Ok(GrantStack::default())
}

/// The batch session's process half.
fn batch_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    boot_runtime(spec.terminal, &crate::PRELUDE, &batch_builtins())
}

/// Everything a script's session is before its boot dispatch.
fn boot_batch(_: &FreshSession, shell: &mut ral_core::Shell) -> Result<GrantStack, Error> {
    shell.set_exit_hints(load_exit_hints());
    boot::register(shell)?;
    Ok(GrantStack::default())
}

/// Load exit-code hints: user override in data dir, else the bundled one.
/// No data base is no override; one that cannot be read is told, and is none.
fn load_exit_hints() -> ExitHints {
    let text = UserFile::xdg("ral", XdgKind::Data, "exit-hints.txt")
        .ok()
        .and_then(|file| {
            file.read().unwrap_or_else(|e| {
                errln!("ral: the bundled exit hints are used: {e}");
                None
            })
        })
        .unwrap_or_default();
    if text.is_empty() {
        ExitHints::bundled()
    } else {
        ExitHints::from_text(&text)
    }
}

/// The REPL makes no child engines — only exarch spawns agents, and only
/// exarch has a base-tag lexicon to resolve a grant against — so this
/// engine's grant policy is a refusal. Saying so is the point of
/// `EngineDefinition`'s field: an engine with no policy is
/// unrepresentable, and a child reaching this policy is told why
/// rather than silently admitted.
fn no_child_engines(_profile: &str) -> Result<Grant, Error> {
    Err(Error::new(ral_core::fact::StateFailure::NoChildEngines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::boot::Boot;
    use ral_core::path::{CwdPath, EnginePath};
    use ral_core::protocol::Run;
    use ral_core::source::SourceOrigin;

    #[test]
    fn every_boundary_in_repl_and_batch_returns_data() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = CwdPath::new(dir.path().to_owned()).unwrap();
        for definition in &ENGINE_DEFINITIONS {
            let spec = EngineSpec::new(definition.tag);
            let runtime = (definition.runtime)(&spec).unwrap();
            let shell = ral_core::Shell::fresh(runtime.into(), cwd.clone(), true);
            for name in shell.builtin_names() {
                let entry = shell
                    .lookup_builtin(name)
                    .expect("manifest entry has a body");
                if entry.decl.is_boundary() {
                    assert!(
                        ral_core::test_access::boundary_result_is_data(
                            ral_core::test_access::builtin_scheme(&entry)
                        ),
                        "{} boundary `{name}` must return data with only deep rows",
                        definition.tag
                    );
                }
            }
        }
    }

    #[test]
    fn every_builtin_doc_gives_its_usage() {
        let builtins = repl_builtins();
        for entry in builtins.statics.iter().flat_map(|set| set.iter()) {
            assert_ne!(entry.decl.synopsis(), entry.decl.doc, "{}", entry.decl.name);
        }
    }

    #[test]
    fn hook_natives_are_no_names() {
        let dir = tempfile::tempdir().unwrap();
        let session = FreshSession::new(EnginePath::Host(dir.path().to_owned()));
        let cwd = CwdPath::new(dir.path().to_owned()).unwrap();
        for definition in &ENGINE_DEFINITIONS {
            let spec = EngineSpec::new(definition.tag);
            let runtime = (definition.runtime)(&spec).unwrap();
            let shell = ral_core::Shell::fresh(runtime.into(), cwd.clone(), true);
            for name in ["_ral-boot", "_external-editor"] {
                assert!(
                    shell.lookup_builtin(name).is_none(),
                    "{} has `{name}` among its builtins",
                    definition.tag
                );
            }
        }
        let spec = EngineSpec::new(REPL);
        let runtime = repl_runtime(&spec).unwrap();
        let mut shell = ral_core::Shell::fresh(
            runtime.into(),
            CwdPath::new(dir.path().to_owned()).unwrap(),
            true,
        );
        boot_repl(&session, &mut shell).unwrap();
        for hook in ["boot", "external-editor"] {
            assert!(
                shell.has_hook(&ral_core::HookName::session(hook)),
                "boot_repl registers no `{hook}` hook"
            );
        }
    }

    #[test]
    fn booted_repl_has_a_scheme_for_every_session_binding() {
        let dir = tempfile::tempdir().unwrap();
        let session = FreshSession::new(EnginePath::Host(dir.path().to_owned()));
        let spec = EngineSpec::new(REPL);
        let runtime = repl_runtime(&spec).unwrap();
        let mut shell = ral_core::Shell::fresh(
            runtime.into(),
            CwdPath::new(dir.path().to_owned()).unwrap(),
            true,
        );
        ral_core::shell::boot::seed_host_env(&mut shell);
        boot_repl(&session, &mut shell).unwrap();
        shell
            .run(Run::captured(
                Boot {
                    args: Vec::new(),
                    no_rc: true,
                    recursion_limit: None,
                    capabilities: Vec::new(),
                }
                .program(),
                SourceOrigin::named("<boot>"),
            ))
            .expect_ran()
            .into_settled()
            .expect("the REPL boot hook must settle");

        assert!(shell.scope_lookup("TERMINAL").is_some());
        for (name, _) in shell.bindings() {
            assert!(
                ral_core::test_access::binding_scheme(&shell, &name).is_some(),
                "booted REPL binding `{name}` has no scheme"
            );
        }
    }
}
