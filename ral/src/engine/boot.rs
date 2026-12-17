//! The boot native: `_ral-boot`, in no surface and bound only as the
//! `Session "boot"` hook, is a front-end's first dispatch. It does in a run
//! what must run — startup files evaluate ral. Capability refusals are data
//! whose host exit is 2; an rc failure remains an error ending.

use super::rc::source::source_rc_file;
use crate::protocol::BOOT_HOOK;
use crate::protocol::boot::{Boot, BootAnswer};
use crate::protocol::rc::RcSettings;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::InvalidFailure;
use ral_core::fact::{
    ArityFailure, BootFailure, BootFailureProfileNotAbsolute, CountRule, HostFailure, InvalidCause,
    ProtocolData, ProtocolFailure, ProtocolFailureDecode, RalFailure, Reason,
};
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
        invalid(InvalidCause::Arity(ArityFailure {
            expected: CountRule::Exactly(1_usize.into()),
            got: args.len().into(),
        }))
    })?;
    let record = FOValue::try_from(argument)
        .map_err(|cause| invalid(InvalidCause::NonData(cause.into())))?;
    let boot = Boot::decode(&record).map_err(|cause| {
        Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode(
            ProtocolFailureDecode {
                kind: ProtocolData::Request,
                operation: NAME.into(),
                cause,
            },
        ))))
    })?;
    // The front-end anchored every profile (`Boot::profiles`); a relative
    // one would now read the shell's cwd, which the rc may yet move.
    if let Some(path) = boot.capabilities.iter().find(|p| !is_absolute(p)) {
        return Err(
            Error::new(Reason::Host(Box::new(HostFailure::Ral(RalFailure::Boot(
                BootFailure::ProfileNotAbsolute(BootFailureProfileNotAbsolute {
                    path: path.clone(),
                }),
            )))))
            .into(),
        );
    }
    let settings = if boot.no_rc {
        RcSettings::default()
    } else {
        source_rc_file(mooring, shell)?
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
    Ok(Value::from(BootAnswer::Settled(settings).encode()))
}

fn invalid(cause: InvalidCause) -> Error {
    Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
        NAME.into(),
        cause,
    ))))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::path::utf8;

    #[test]
    fn boot_renders_a_capability_profiles_compile_rejection_engine_side() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("broken.ral");
        std::fs::write(&profile, "let [").unwrap();
        let mut shell = Shell::root(
            ral_core::test_helper::core_runtime().into(),
            ral_core::test_helper::process_cwd(),
        );
        register(&mut shell).unwrap();
        let request = Boot {
            no_rc: true,
            recursion_limit: None,
            capabilities: vec![utf8(&profile).unwrap().to_owned()],
        };
        let answer = boot(
            &[Value::from(request.encode())],
            &Mooring::adrift(),
            &mut shell,
        )
        .unwrap();
        let BootAnswer::CapabilitiesRefused(diagnostic) =
            BootAnswer::decode(&FOValue::try_from(&answer).unwrap()).unwrap()
        else {
            panic!("a rejected capability profile is a boot answer, not an rc failure")
        };
        assert!(diagnostic.contains("--capabilities"), "{diagnostic}");
        assert!(
            diagnostic.contains("broken.ral:1:5") && diagnostic.contains("[L0002]"),
            "{diagnostic}"
        );
    }

    #[test]
    fn boot_refusals_keep_arity_nondata_and_decode_distinct() {
        fn shell() -> Shell {
            let mut shell = Shell::root(
                ral_core::test_helper::core_runtime().into(),
                ral_core::test_helper::process_cwd(),
            );
            register(&mut shell).unwrap();
            shell
        }
        fn refused(args: &[Value]) -> Error {
            let Err(Break::Error(error)) = boot(args, &Mooring::adrift(), &mut shell()) else {
                panic!("expected boot refusal")
            };
            assert_eq!(error.hints(), []);
            assert!(error.context().is_none());
            error
        }
        assert_eq!(
            refused(&[]).reason,
            invalid(InvalidCause::Arity(ArityFailure {
                expected: CountRule::Exactly(1_usize.into()),
                got: 0_usize.into()
            }))
            .reason
        );
        let block = crate::testkit::eval(&mut shell(), "{ return () }");
        assert_eq!(
            refused(&[Value::list(vec![block])]).reason,
            invalid(InvalidCause::NonData(ral_core::fact::NonData {
                leaf: ral_core::fact::OpaqueKind::Block,
                nested: true
            }))
            .reason
        );
        let malformed = FOValue::Int { value: 4 };
        assert_eq!(
            refused(&[malformed.clone().into()]).reason,
            Reason::Protocol(Box::new(ProtocolFailure::Decode(ProtocolFailureDecode {
                kind: ProtocolData::Request,
                operation: NAME.into(),
                cause: Boot::decode(&malformed).err().unwrap()
            })))
        );
        let relative = Boot {
            no_rc: true,
            recursion_limit: None,
            capabilities: vec!["relative.ral".into()],
        };
        assert_eq!(
            refused(&[relative.encode().into()]).reason,
            Reason::Host(Box::new(HostFailure::Ral(RalFailure::Boot(
                BootFailure::ProfileNotAbsolute(BootFailureProfileNotAbsolute {
                    path: "relative.ral".into()
                })
            ))))
        );
    }
}
