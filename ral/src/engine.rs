//! Everything of this binary that runs on a `Shell`: the engine definitions a
//! session boots into (`repl` for the interactive session, `batch` for a
//! script), the boot native, rc sourcing, the plugin installer, the `_ed-*`
//! builtins and the external editor.
//!
//! The front-ends reach it only through [`ENGINE_DEFINITIONS`] and the protocol.

mod boot;
mod ed_builtins;
mod external_editor;
mod install;
mod rc;

#[cfg(test)]
pub(crate) use {ed_builtins::ED_BUILTINS, rc::source::source_rc};

use crate::protocol::boot::{BATCH, BatchConfig, REPL};
use ral_core::Runtime;
use ral_core::data::datum::Datum as _;
use ral_core::engine::EngineDefinition;
use ral_core::err;
use ral_core::error::Error;
use ral_core::io::terminal;
use ral_core::protocol::{EngineSpec, FreshSession};
use ral_core::shell::boot::boot_runtime;
use ral_core::shell::load::LoadError;

pub(crate) static ENGINE_DEFINITIONS: [EngineDefinition; 2] = [
    EngineDefinition {
        tag: REPL,
        runtime: repl_runtime,
        boot: boot_repl,
        resolve_profile: no_child_engines,
    },
    EngineDefinition {
        tag: BATCH,
        runtime: batch_runtime,
        boot: boot_batch,
        resolve_profile: no_child_engines,
    },
];

/// The REPL surface: the batch surface plus the `_ed-*` editor builtins.
fn repl_surface() -> ral_core::HostSurface {
    let mut surface = batch_surface();
    surface.statics.push(ed_builtins::ED_BUILTINS);
    surface
}

/// The batch surface: core plus `watch` and `surface` (their docs say why
/// they are host-installed). `--check` types against the same value, so
/// the two agree by construction.
fn batch_surface() -> ral_core::HostSurface {
    ral_core::HostSurface {
        statics: vec![
            ral_core::shell::builtins::WATCH_BUILTIN,
            ral_core::shell::builtins::SURFACE_BUILTIN,
        ],
        captured: Vec::new(),
    }
}

/// The REPL's process half.
fn repl_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    boot_runtime(spec.terminal, &crate::PRELUDE, &repl_surface())
}

/// Everything an interactive session is before rc.
fn boot_repl(
    _: &FreshSession,
    shell: &mut ral_core::Shell,
) -> Result<Option<ral_core::authority::policy::Grant<ral_core::authority::policy::Resolved>>, Error>
{
    shell.set_exit_hints(crate::platform::load_exit_hints());
    shell.set_interactive(true);
    let terminal = ral_core::Value::from(shell.terminal().record());
    shell.set_var(
        "TERMINAL".into(),
        terminal,
        ral_core::io::terminal::TerminalState::scheme(),
    );
    external_editor::register(shell)?;
    boot::register(shell)?;
    Ok(None)
}

/// The batch session's process half.
fn batch_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    boot_runtime(spec.terminal, &crate::PRELUDE, &batch_surface())
}

/// Everything a script's session is before its boot dispatch.
fn boot_batch(
    session: &FreshSession,
    shell: &mut ral_core::Shell,
) -> Result<Option<ral_core::authority::policy::Grant<ral_core::authority::policy::Resolved>>, Error>
{
    let config = BatchConfig::decode(&session.host_config).map_err(|cause| {
        Error::new(ral_core::fact::Reason::Protocol(Box::new(
            ral_core::fact::ProtocolFailure::Decode {
                kind: ral_core::fact::ProtocolData::HostConfig,
                operation: "batch".into(),
                cause,
            },
        )))
    })?;
    shell.set_exit_hints(crate::platform::load_exit_hints());
    shell.set_args(config.args);
    boot::register(shell)?;
    Ok(None)
}

/// The REPL makes no child engines — only exarch spawns agents, and only
/// exarch has a base-tag lexicon to resolve a grant against — so this
/// engine's grant policy is a refusal. Saying so is the point of
/// `EngineDefinition`'s field: an engine with no policy is
/// unrepresentable, and a child reaching this policy is told why
/// rather than silently admitted.
fn no_child_engines(
    _grant: &str,
    _resolver: &ral_core::authority::grant::freeze::GrantResolver,
) -> Result<ral_core::authority::policy::Grant<ral_core::authority::policy::Resolved>, Error> {
    Err(Error::new(ral_core::fact::Reason::State(Box::new(
        ral_core::fact::StateFailure::NoChildEngines,
    ))))
}

/// Print a failed load's report, then `ral: {what}: …` saying how far it got:
/// skipped whole if it never compiled, which a compile report cannot say, or
/// else `ran`, for a caller with that to say.
fn report_failed_load(shell: &ral_core::Shell, what: &str, e: &LoadError, ran: Option<&str>) {
    err!("{}", e.render(shell.sources(), shell.exit_hints()));
    let why = match e {
        LoadError::Compile { .. } => Some("skipped, since it does not compile"),
        LoadError::Run(_) => ran,
    };
    if let Some(why) = why {
        terminal::cmd_error("ral", &format!("{what}: {why}"));
    }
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
        let surface = repl_surface();
        for entry in surface.statics.iter().flat_map(|set| set.iter()) {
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
                    "{} has `{name}` in its surface",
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
