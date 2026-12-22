//! Nullary builtins that read the shell's dynamic environment or evaluator state.

use crate::fact::{AmbientSetting, Reason, StateFailure};
use crate::shell::runtime::{Error, Mooring, Settled, Shell, Value};
use crate::ty::Site;
use std::sync::Arc;

pub(super) fn cwd(shell: &Shell) -> Settled<Value> {
    let cwd = crate::path::to_text(shell.cwd()).map_err(|e| {
        crate::error::Error::invalid("cwd", crate::fact::InvalidCause::Path((&e).into()))
    })?;
    Ok(Value::string(cwd))
}

/// Home as ral shows it: the spelling `~` expands to
/// ([`crate::path::TildePath::shown`]), so `~/x` and `"!{home}/x"` are
/// the same string on every host.
pub(super) fn home(shell: &Shell) -> Result<Value, Error> {
    let home = shell.dynamic_env.require_home()?;
    Ok(Value::string(crate::path::shown(home)))
}

/// The host environment under the overlay:
/// [`EnvVars::visible`](crate::environ::EnvVars::visible).
pub(super) fn env(shell: &Shell) -> Value {
    Value::map(
        shell
            .dynamic_env
            .env_overrides()
            .visible()
            .map(|(k, v)| (k, Value::string(v))),
    )
}

pub(super) fn builtin_env(
    _args: &[Value],
    site: &Arc<Site>,
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    site.admitted("env", env(shell), shell)
}

pub(super) fn args(shell: &Shell) -> Value {
    Value::list(
        shell
            .dynamic_env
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
        .ok_or_else(|| {
            Error::new(Reason::State(Box::new(StateFailure::MissingAmbient(
                AmbientSetting::User,
            ))))
        })
}

pub(super) fn nproc() -> Value {
    Value::int(
        std::thread::available_parallelism().map_or(1, |n| i64::try_from(n.get()).unwrap_or(1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
