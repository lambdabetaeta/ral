//! The boot native: `_ral-boot`, in no surface and bound only as the
//! `Session "boot"` hook, is a front-end's first dispatch. It does in a run
//! what must run — startup files evaluate ral. Capability refusals are data
//! whose host exit is 2; an rc failure remains an error ending.

use super::plugins::source_plugins_file;
use super::rc::source::source_rc_file;
use crate::protocol::BOOT_HOOK;
use crate::protocol::boot::{Boot, BootAnswer};
use crate::protocol::failure::{BootFailure, RalFailure};
use crate::protocol::plugin::PluginHook;
use crate::protocol::rc::RcSettings;
use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::errln;
use ral_core::error::Error;
use ral_core::fact::{CountRule, InvalidCause, ProtocolData, ProtocolFailure, Reason};
use ral_core::path::is_absolute;
use ral_core::shell::load::LoadError;
use ral_core::shell::runtime::{Break, DefaultPolicy, HookName, HookSig, Mooring, Settled};
use ral_core::ty::{Binders, Row, Ty, Typed as _};
use ral_core::typecheck::builtins::{fun, pure, thunk};
use ral_core::{RegisterError, Shell, Value};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

const NAME: &str = "_ral-boot";

pub(crate) fn hook() -> HookName {
    HookName::session(BOOT_HOOK)
}

static BOOT: BuiltinEntry = BuiltinEntry::new(
    Cow::Borrowed(NAME),
    scheme,
    "_ral-boot <record>  — boot the session: the front-end's first dispatch, once.",
    BuiltinBody::Static(boot),
);

/// The request row stays open; the answer distinguishes host refusals.
fn scheme(binders: &mut Binders) -> Ty {
    let row = binders.row(false);
    thunk(fun(Ty::record(Row::var(row)), pure(BootAnswer::ty())))
}

/// Register the native as the `Session "boot"` hook. It is no name in Σ: the
/// hook is its only entry point.
pub(crate) fn register(shell: &mut Shell) -> Result<(), Error> {
    shell
        .register_hook(
            hook(),
            Value::builtin(Arc::new(BOOT.clone())),
            HookSig::Hook {
                kind: "boot".into(),
            },
            DefaultPolicy::denied(),
        )
        .map_err(RegisterError::into_error)
}

/// Spent on first use: the hook goes, so a second call finds none. The CLI's
/// overrides land after the rc, and `--capabilities` narrows from there: rc
/// is operator-trusted bootstrap, the user's ceiling is the last word.
fn boot(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    shell.unregister_hook(&hook());
    let argument = args.first().ok_or_else(|| {
        Error::invalid(
            NAME,
            InvalidCause::Arity {
                expected: CountRule::Exactly(1_usize.into()),
                got: args.len().into(),
            },
        )
    })?;
    let record = FOValue::try_from(argument)
        .map_err(|cause| Error::invalid(NAME, InvalidCause::NonData(cause)))?;
    let boot = Boot::decode(&record).map_err(|cause| {
        Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
            kind: ProtocolData::Request,
            operation: NAME.into(),
            cause,
        })))
    })?;
    // The front-end anchored every profile (`Boot::profiles`); a relative
    // one would now read the shell's cwd, which the rc may yet move.
    if let Some(path) = boot.capabilities.iter().find(|p| !is_absolute(p)) {
        return Err(Error::new(Reason::host(&RalFailure::Boot(
            BootFailure::ProfileNotAbsolute(path.clone()),
        )))
        .into());
    }
    let mut settings = if boot.no_rc {
        RcSettings::default()
    } else {
        let settings = source_rc_file(mooring, shell)?;
        RcSettings {
            plugins: source_plugins_file(mooring, shell)?,
            ..settings
        }
    };
    if let Some(n) = boot.recursion_limit {
        shell.set_stack_limit(n);
    }
    let paths: Vec<PathBuf> = boot.capabilities.iter().map(Into::into).collect();
    match ral_core::shell::load::profile::apply_session_profiles(mooring, shell, &paths) {
        Ok(()) => {}
        Err(e @ (LoadError::Compile { .. } | LoadError::Run(Break::Error(_)))) => {
            let diagnostic = e
                .with_context("--capabilities")
                .render(shell.sources(), shell.exit_hints());
            return Ok(Value::from(
                BootAnswer::CapabilitiesRefused(diagnostic).encode(),
            ));
        }
        Err(LoadError::Run(escape @ Break::Escape(_))) => return Err(escape),
    }
    withhold_the_line(shell, &mut settings);
    Ok(Value::from(BootAnswer::Settled(settings).encode()))
}

/// Leave out the hooks that are given the line where the session may not both
/// read and write the editor, and say so.
fn withhold_the_line(shell: &mut Shell, settings: &mut RcSettings) {
    if !settings.plugins.iter().any(PluginHook::sees_the_line) {
        return;
    }
    let denied = [EditorVerb::Read, EditorVerb::Write]
        .into_iter()
        .try_for_each(|verb| shell.check(Flag::Editor(verb), "a plugin that is given the line"));
    if let Err(Break::Error(denied)) = denied {
        errln!("ral: {}; no plugin is given the line", denied.describe());
        settings.plugins.retain(|hook| !hook.sees_the_line());
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// Dispatch the boot native on `args` in a shell holding it.
    fn booted(args: &[Value]) -> Settled<Value> {
        let mut shell = ral_core::test_helper::core_shell();
        register(&mut shell).unwrap();
        boot(args, &Mooring::adrift(), &mut shell)
    }

    fn under_profile(profile: String) -> FOValue {
        Boot {
            no_rc: true,
            recursion_limit: None,
            capabilities: vec![profile],
        }
        .encode()
    }

    /// A rejected capability profile is an answer, rendered where its source
    /// is, and no failure of the boot.
    #[test]
    fn boot_renders_a_capability_profiles_compile_rejection_engine_side() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("broken.ral");
        std::fs::write(&profile, "let [").unwrap();
        let request = under_profile(ral_core::path::utf8(&profile).unwrap().to_owned());
        let answer = booted(&[request.into()]).unwrap();
        let answer = BootAnswer::decode(&FOValue::try_from(&answer).unwrap()).unwrap();
        let BootAnswer::CapabilitiesRefused(diagnostic) = answer else {
            panic!("expected a refusal")
        };
        for part in ["--capabilities", "broken.ral:1:5", "[L0002]"] {
            assert!(diagnostic.contains(part), "{part}: {diagnostic}");
        }
    }

    #[test]
    fn boot_refusals_keep_arity_nondata_and_decode_distinct() {
        let block = crate::testkit::eval(
            &mut ral_core::test_helper::core_shell(),
            "return [{ return () }]",
        );
        let malformed = FOValue::Int { value: 4 };
        for (args, reason) in [
            (
                vec![],
                Error::invalid(
                    NAME,
                    InvalidCause::Arity {
                        expected: CountRule::Exactly(1_usize.into()),
                        got: 0_usize.into(),
                    },
                )
                .reason,
            ),
            (
                vec![block],
                Error::invalid(
                    NAME,
                    InvalidCause::NonData(ral_core::data::NotData {
                        leaf: ral_core::data::Opaque::Block,
                        nested: true,
                    }),
                )
                .reason,
            ),
            (
                vec![malformed.clone().into()],
                Reason::Protocol(Box::new(ProtocolFailure::Decode {
                    kind: ProtocolData::Request,
                    operation: NAME.into(),
                    cause: Boot::decode(&malformed).err().unwrap(),
                })),
            ),
            (
                vec![under_profile("relative.ral".into()).into()],
                Reason::host(&RalFailure::Boot(BootFailure::ProfileNotAbsolute(
                    "relative.ral".into(),
                ))),
            ),
        ] {
            let Err(Break::Error(error)) = booted(&args) else {
                panic!("accepted: {args:?}")
            };
            assert_eq!(error.reason, reason);
        }
    }
}
