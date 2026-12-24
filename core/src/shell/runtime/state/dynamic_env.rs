//! Environment overrides and path resolution for the dynamic environment.

use super::DynamicEnv;
use crate::environ::{EnvVars, Reserved};
use crate::fact::{AmbientSetting, Reason, StateFailure};
use crate::path::{Abbrev, CwdPath, Resolver};
use crate::record;

impl DynamicEnv {
    pub fn env_overrides(&self) -> &EnvVars {
        &self.env_overrides
    }

    /// # Errors
    /// `k` is [`Reserved`].
    pub fn set_env_var(
        &mut self,
        k: impl Into<String>,
        v: impl Into<String>,
    ) -> Result<(), Reserved> {
        self.env_overrides.insert(k.into(), v.into())
    }

    /// Lay `over` on the overrides, its bindings winning.
    pub(crate) fn overlay_env(&mut self, over: &EnvVars) {
        self.env_overrides.overlay(over);
    }

    pub(crate) fn home(&self) -> Option<String> {
        self.env_overrides.home()
    }

    /// [`Self::home`], or a typed missing-ambient refusal: what
    /// `~` and `home` ask for, each showing it through [`crate::path`].
    ///
    /// # Errors
    /// `HOME` is unset.
    pub(crate) fn require_home(&self) -> Result<String, crate::shell::runtime::Error> {
        self.home().ok_or_else(no_home)
    }

    /// `abbrev` written out, as ral shows a path.
    ///
    /// # Errors
    /// `HOME` is unset.
    pub(crate) fn expand(&self, abbrev: &Abbrev) -> Result<String, crate::shell::runtime::Error> {
        let dir = abbrev.dir(&self.env_overrides).ok_or_else(no_home)?;
        Ok(abbrev.shown(&dir))
    }

    /// The `USER` stamped on observations.  Overrides only, with no
    /// host-env fallback, so it names nobody until a front end has run
    /// [`boot_shell`](crate::shell::boot::boot_shell).
    /// An empty binding names nobody either.
    pub fn principal(&self) -> Option<String> {
        self.env_overrides
            .get("USER")
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
    }

    /// A [`Resolver`] bound to this layer's environment and cwd: what anchors
    /// a written path before its walk.
    pub(crate) fn resolver(&self) -> Resolver<'_> {
        Resolver::at(&self.env_overrides, self.cwd())
    }
}

// Handler frames are marshalled separately; this field is Unit.
record!(DynamicEnv<()> {
    env_overrides: "env-overrides",
    cwd: "cwd",
    grants: "grants",
    handlers: "handlers",
    args: "args"
});

fn no_home() -> crate::shell::runtime::Error {
    crate::shell::runtime::Error::new(Reason::State(Box::new(StateFailure::MissingAmbient(
        AmbientSetting::Home,
    ))))
}

#[cfg(test)]
impl DynamicEnv {
    /// Test environment with `grants` at the process's cwd.
    pub(crate) fn under_grants(grants: crate::authority::policy::GrantStack) -> Self {
        Self {
            env_overrides: EnvVars::default(),
            cwd: crate::test_helper::process_cwd(),
            grants,
            handlers: super::HandlerStack::default(),
            args: Vec::new(),
        }
    }
}

impl<H> DynamicEnv<H> {
    /// The cwd cell's directory.
    pub(crate) fn cwd(&self) -> &CwdPath {
        &self.cwd
    }

    pub(crate) fn map_handlers<G>(self, f: impl FnOnce(H) -> G) -> DynamicEnv<G> {
        let Self {
            env_overrides,
            cwd,
            grants,
            handlers,
            args,
        } = self;
        DynamicEnv {
            env_overrides,
            cwd,
            grants,
            handlers: f(handlers),
            args,
        }
    }

    pub(crate) fn with_handlers<G>(&self, handlers: G) -> DynamicEnv<G> {
        DynamicEnv {
            env_overrides: self.env_overrides.clone(),
            cwd: self.cwd.clone(),
            grants: self.grants.clone(),
            handlers,
            args: self.args.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_home_is_a_missing_ambient_fact_without_stored_advice() {
        let shell = crate::test_helper::core_shell();
        let mut dynamic_env = shell.dynamic_env;
        dynamic_env.env_overrides = EnvVars::default();
        for &key in crate::host::HOME_VARS {
            dynamic_env.set_env_var(key, "").unwrap();
        }
        let error = dynamic_env.require_home().unwrap_err();
        assert_eq!(
            error.reason,
            Reason::State(Box::new(StateFailure::MissingAmbient(AmbientSetting::Home)))
        );
        dynamic_env.set_env_var("HOME", "/effective/home").unwrap();
        assert_eq!(dynamic_env.require_home().unwrap(), "/effective/home");
    }
}
