//! Nullary builtins that read the shell's dynamic environment or evaluator state.

use crate::authority::guard::Denial;
use crate::authority::policy::{Privilege, Withheld};
use crate::fact::{AmbientSetting, DecodeCause, StateFailure};
use crate::host;
use crate::shell::runtime::{Break, Error, Mismatch, Mooring, Settled, Shell, Value};
use crate::ty::Site;

pub(super) fn cwd(shell: &Shell) -> Settled<Value> {
    let cwd = crate::path::to_text(shell.cwd()).map_err(|e| {
        crate::error::Error::invalid("cwd", crate::fact::InvalidCause::Path((&e).into()))
    })?;
    Ok(Value::string(cwd))
}

/// Home as ral shows it: the spelling `~` expands to
/// ([`crate::path::Abbrev::shown`]), so `~/x` and `"!{home}/x"` are
/// the same string on every host.
pub(super) fn home(shell: &Shell) -> Result<Value, Error> {
    let home = shell.dynamic.ambient.require_home()?;
    Ok(Value::string(crate::path::shown(home)))
}

/// The host environment under the overlay:
/// [`EnvVars::visible`](crate::environ::EnvVars::visible).
pub(super) fn env(shell: &Shell) -> Value {
    Value::map(
        shell
            .dynamic
            .ambient
            .env_overrides()
            .visible(&shell.dynamic.ambient.grants)
            .map(|(k, v)| (k, Value::string(v))),
    )
}

pub(super) fn builtin_env(
    _args: &[Value],
    site: &Site,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let value = env(shell);
    let refusal = |why| withheld(&why, shell).unwrap_or_else(|| why.refusal("env", shell));
    site.admit(&value).map_err(refusal)?;
    Ok(value)
}

/// The refusal where the name that `mismatch` misses is set outside and the
/// grants do not give it.
fn withheld(mismatch: &Mismatch, shell: &Shell) -> Option<Break> {
    let DecodeCause::MissingField(name) = &mismatch.failure().cause else {
        return None;
    };
    if host::var_os(name).is_none() || shell.gives_env(name) {
        return None;
    }
    let variable = Privilege::Env(Some(name.as_str().into()));
    let why = shell.dynamic.ambient.grants.withheld(&variable)?;
    let (name, denied) = (name.clone(), matches!(why, Withheld::Excluded { .. }));
    let witness = (mismatch.witness()).and_then(|at| shell.sources().passage(at));
    let refusal = Error::new(Denial::Env { name, denied });
    Some(refusal.with_witness(witness).into())
}

pub(super) fn args(shell: &Shell) -> Value {
    Value::list(
        shell
            .session
            .args
            .iter()
            .cloned()
            .map(Value::string)
            .collect(),
    )
}

pub(super) fn user(shell: &Shell) -> Result<Value, Error> {
    shell
        .env_overrides()
        .user()
        .map(Value::string)
        .ok_or_else(|| Error::new(StateFailure::MissingAmbient(AmbientSetting::User)))
}

pub(super) fn nproc() -> Value {
    Value::int(
        std::thread::available_parallelism().map_or(1, |n| i64::try_from(n.get()).unwrap_or(1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunIo;
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::fact::Reason;
    use crate::protocol::Run;
    use crate::source::SourceOrigin;

    #[test]
    fn a_name_that_the_grants_withhold_is_named_and_its_value_is_not() {
        const NAME: &str = "RAL_AMBIENT_TEST_HELD";
        crate::host::test_support::with_var(NAME, Some("hunter2"), || {
            let mut shell = crate::test_helper::fresh_shell();
            shell
                .ambient_mut()
                .grants
                .push(crate::test_helper::layer(Grant {
                    allow: Side {
                        env: listed([]),
                        ..Side::default()
                    },
                    ..Grant::default()
                }));
            let mut ask = |script: &str| {
                let report = shell.run(Run {
                    io: RunIo::Capture,
                    ..Run::foreground(script, SourceOrigin::named("<test>"))
                });
                let refused = report.expect_ran().into_settled().unwrap_err();
                format!("{refused:?}")
            };
            let named = ask(&format!("!{{env}}[{NAME}]"));
            assert!(named.contains("Env") && named.contains(NAME), "{named}");
            assert!(!named.contains("hunter2"), "{named}");
            let computed = ask(&format!("let k = '{NAME}'\n!{{env}}[$k]"));
            assert!(!computed.contains("denied: false"), "{computed}");
        });
    }

    #[test]
    fn absent_user_is_a_missing_ambient_setting() {
        let shell = crate::test_helper::core_shell();
        crate::host::test_support::with_vars_cleared(&["USER", "USERNAME"], || {
            assert_eq!(
                user(&shell).unwrap_err().reason,
                Reason::State(Box::new(StateFailure::MissingAmbient(AmbientSetting::User)))
            );
        });
    }
}
