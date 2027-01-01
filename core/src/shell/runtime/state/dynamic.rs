//! `ψ`: what a computation inherits from whoever runs it.

use super::Shell;
use crate::authority::policy::GrantStack;
use crate::data::datum::Datum;
use crate::environ::EnvVars;
use crate::fact::{AmbientSetting, DecodeCause, StateFailure};
use crate::io::Io;
use crate::path::{Abbrev, CwdPath, Resolver};
use crate::process::Scope;
use crate::shell::concurrency::WorkerParent;
use crate::shell::runtime::{HandlerFrame, Provenance};
use crate::source::Span;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

/// What a computation inherits from whoever runs it. A frame keeps the one it was pushed under.
#[derive(Clone)]
pub(crate) struct Dynamic {
    pub(crate) ambient: Arc<Ambient>,
    pub(crate) control: Control,
}

/// The handlers in force, innermost last.
pub(crate) type Handlers = imbl::Vector<Arc<HandlerFrame>>;

/// What a session owns and a program narrows: `within`, `grant`, an arm.
#[derive(Clone)]
pub(crate) struct Ambient {
    /// `PWD` is [`Shell::cwd`].
    pub(crate) env_overrides: EnvVars,
    pub(crate) grants: GrantStack,
    pub(crate) handlers: Handlers,
}

/// What a run owns.
#[derive(Clone)]
pub(crate) struct Control {
    pub(crate) io: Arc<Io>,
    /// The innermost visible call.
    pub(crate) site: Provenance<Span>,
    /// It starts at `Mooring::home`; a shield narrows it.
    pub(crate) scope: Scope,
    /// A pipeline's stages have their shell's.
    pub(crate) workers: WorkerParent,
}

/// What a session's image says of its context; the handlers in force are sent apart.
#[derive(Debug, Clone, Datum)]
pub(crate) struct Context {
    pub(crate) env_overrides: EnvVars,
    pub(crate) cwd: CwdPath,
    pub(crate) grants: GrantStack,
    pub(crate) args: Vec<String>,
}

impl Shell {
    /// The ambient in force, to change for what runs next.
    pub(crate) fn ambient_mut(&mut self) -> &mut Ambient {
        Arc::make_mut(&mut Arc::make_mut(&mut self.dynamic).ambient)
    }

    /// The control in force, to change for what runs next.
    pub(crate) fn control_mut(&mut self) -> &mut Control {
        &mut Arc::make_mut(&mut self.dynamic).control
    }

    /// The session's own ambient, to edit. A machine would undo the edit as it ended.
    ///
    /// # Panics
    /// If a machine is running.
    pub(crate) fn session_ambient(&mut self) -> &mut Ambient {
        assert!(
            self.local.machine_depth == 0,
            "a session is not edited while a machine runs on it"
        );
        self.ambient_mut()
    }

    /// Run `body` under `edit` of this control. The ambient stays as `body` leaves it: the `boot`
    /// hook edits the session from inside a run.
    pub(crate) fn with_control<R>(
        &mut self,
        edit: impl FnOnce(&mut Control),
        body: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved = self.dynamic.control.clone();
        edit(self.control_mut());
        self.bracketed(body, |shell| *shell.control_mut() = saved)
    }

    /// Run `body`, then `undo`, on a return and a panic alike.
    pub(crate) fn bracketed<R>(
        &mut self,
        body: impl FnOnce(&mut Self) -> R,
        undo: impl FnOnce(&mut Self),
    ) -> R {
        let result = catch_unwind(AssertUnwindSafe(|| body(self)));
        undo(self);
        result.unwrap_or_else(|payload| resume_unwind(payload))
    }

    /// The cancellation scope in force.
    pub(crate) fn scope(&self) -> &Scope {
        &self.dynamic.control.scope
    }

    /// The streams in force.
    pub(crate) fn io(&self) -> &Io {
        &self.dynamic.control.io
    }

    /// What anchors a written path before its walk: the environment and the directory in force.
    pub(crate) fn resolver(&self) -> Resolver<'_> {
        Resolver::at(&self.dynamic.ambient.env_overrides, &self.cwd)
    }
}

impl Control {
    pub(crate) fn io_mut(&mut self) -> &mut Io {
        Arc::make_mut(&mut self.io)
    }
}

impl Ambient {
    /// # Errors
    /// The pair cannot be bound.
    pub fn set_env_var(
        &mut self,
        k: impl Into<String>,
        v: impl Into<String>,
    ) -> Result<(), DecodeCause> {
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
        let dir = abbrev.base.dir(&self.env_overrides).ok_or_else(no_home)?;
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
}

fn no_home() -> crate::shell::runtime::Error {
    crate::shell::runtime::Error::new(StateFailure::MissingAmbient(AmbientSetting::Home))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::Reason;

    #[test]
    fn require_home_is_a_missing_ambient_fact_without_stored_advice() {
        let mut shell = crate::test_helper::core_shell();
        let ambient = shell.ambient_mut();
        ambient.env_overrides = EnvVars::default();
        for &key in crate::host::HOME_VARS {
            ambient.set_env_var(key, "").unwrap();
        }
        let error = ambient.require_home().unwrap_err();
        assert_eq!(
            error.reason,
            Reason::State(Box::new(StateFailure::MissingAmbient(AmbientSetting::Home)))
        );
        ambient.set_env_var("HOME", "/effective/home").unwrap();
        assert_eq!(ambient.require_home().unwrap(), "/effective/home");
    }
}
