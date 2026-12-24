//! Session hooks registered by the host and dispatched through `Program::Hook`.
//! Lexical and command lookup do not consult this table.

use crate::fact::{
    HookName, HookRegistrationFailure, HookSignature, Reason, StateFailure, ValueShape,
};
use crate::io::RunIo;
use crate::process::RequestedTerminalAccess;
use crate::shell::runtime::{Shell, Value, View};

use std::collections::hash_map::Entry;
use std::fmt;

// ── Hook signature ──────────────────────────────────────────────────────

/// A hook kind's fixed arity and diagnostic label. Registration checks a
/// native's residual arity against it; a block's is not checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookSig {
    /// A parameterless `Block`: the prompt body and the startup block.
    Block,
    Hook {
        kind: String,
    },
}

impl HookSig {
    /// Parameters a hook under this signature takes.
    pub(crate) fn expected_arity(&self) -> usize {
        match self {
            Self::Block => 0,
            Self::Hook { .. } => 1,
        }
    }
}

impl From<HookSig> for HookSignature {
    fn from(sig: HookSig) -> Self {
        match sig {
            HookSig::Block => Self::Block,
            HookSig::Hook { kind } => Self::Hook(kind),
        }
    }
}

// ── Per-hook policy ─────────────────────────────────────────────────────

/// The host-stated policy for a hook's runs.
///
/// [`Shell::run`] replaces requested terminal access, applies capture if
/// requested by the policy, and runs `aside` hooks in [`Shell::join_session`]
/// without committing their shell state to the parent.
#[derive(Debug, Clone)]
pub struct DefaultPolicy {
    pub terminal: RequestedTerminalAccess,
    pub(crate) io: RunIo,
    pub(crate) aside: bool,
}

impl DefaultPolicy {
    pub const fn denied() -> Self {
        Self {
            terminal: RequestedTerminalAccess::Denied,
            io: RunIo::Inherit,
            aside: false,
        }
    }

    pub const fn leased() -> Self {
        Self {
            terminal: RequestedTerminalAccess::Leased,
            ..Self::denied()
        }
    }

    /// As [`Self::denied`], its output captured and never written.
    pub const fn captured() -> Self {
        Self {
            io: RunIo::Capture,
            ..Self::denied()
        }
    }

    pub const fn prompt() -> Self {
        Self {
            io: RunIo::Prompt,
            ..Self::denied()
        }
    }

    /// This policy, its runs taken aside.
    #[must_use]
    pub const fn aside(self) -> Self {
        Self {
            aside: true,
            ..self
        }
    }
}

// ── Hook ────────────────────────────────────────────────────────────────

/// One entry in the hook table: a named, policy-tagged run root.
#[derive(Debug, Clone)]
pub struct Hook {
    pub(crate) value: Value,
    pub(crate) policy: DefaultPolicy,
}

impl Hook {
    /// Validate that `value` is a block or a native of the required arity.
    /// The registering host is responsible for the block's type.
    ///
    /// # Errors
    /// [`RegisterError::NotFunction`] if it is neither,
    /// [`RegisterError::ArityMismatch`] if a native's arity differs.
    pub fn vet(
        name: &HookName,
        value: Value,
        sig: HookSig,
        policy: DefaultPolicy,
    ) -> Result<Self, RegisterError> {
        let expected = sig.expected_arity();
        match value.view() {
            View::Builtin(entry) => {
                let actual = entry.decl.fixed_arity();
                if actual == expected {
                    Ok(Self { value, policy })
                } else {
                    Err(RegisterError::ArityMismatch {
                        name: name.clone(),
                        expected,
                        actual,
                        signature: sig.into(),
                    })
                }
            }
            View::Thunk { .. } => Ok(Self { value, policy }),
            _ => Err(RegisterError::NotFunction {
                name: name.clone(),
                actual: value.shape(),
            }),
        }
    }
}

// ── Registration errors ─────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum RegisterError {
    NotFunction {
        name: HookName,
        actual: ValueShape,
    },
    ArityMismatch {
        name: HookName,
        expected: usize,
        actual: usize,
        signature: HookSignature,
    },
    AlreadyRegistered {
        name: HookName,
    },
    NoSession,
}

impl RegisterError {
    /// Project the registration refusal without rendering it.
    pub fn into_error(self) -> crate::error::Error {
        crate::error::Error::new(Reason::from(&self))
    }
}

impl From<&RegisterError> for Reason {
    fn from(error: &RegisterError) -> Self {
        let failure = match error {
            RegisterError::NotFunction { name, actual } => HookRegistrationFailure::NotFunction {
                name: name.clone(),
                actual: *actual,
            },
            RegisterError::ArityMismatch {
                name,
                expected,
                actual,
                signature,
            } => HookRegistrationFailure::Arity {
                name: name.clone(),
                expected: (*expected).into(),
                actual: (*actual).into(),
                signature: signature.clone(),
            },
            RegisterError::AlreadyRegistered { name } => {
                HookRegistrationFailure::AlreadyRegistered(name.clone())
            }
            RegisterError::NoSession => HookRegistrationFailure::NoSession,
        };
        Self::State(Box::new(StateFailure::HookRegistration(failure)))
    }
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&Reason::from(self).to_string())
    }
}

// ── The session's hook table ────────────────────────────────────────────

impl Shell {
    /// Register a function [`Value`] — a block or native — as a
    /// named run root in the session hook table.
    ///
    /// It fires only on a host-dispatched `Program::Hook` run, never as `$name`
    /// and never as a command. The caller supplies a block of the slot's type.
    ///
    /// # Errors
    /// Whatever [`Hook::vet`] raises, [`RegisterError::NoSession`] on a
    /// child shell, [`RegisterError::AlreadyRegistered`] if `name` is taken.
    pub fn register_hook(
        &mut self,
        name: HookName,
        value: Value,
        sig: HookSig,
        policy: DefaultPolicy,
    ) -> Result<(), RegisterError> {
        let hook = Hook::vet(&name, value, sig, policy)?;
        let table = self
            .session
            .hooks
            .as_mut()
            .ok_or(RegisterError::NoSession)?;
        let Entry::Vacant(slot) = table.entry(name.clone()) else {
            return Err(RegisterError::AlreadyRegistered { name });
        };
        slot.insert(hook);
        Ok(())
    }

    /// Install already-vetted hooks, replacing any of the same name.  Fails
    /// only on a child shell, before changing anything.
    ///
    /// # Errors
    /// [`RegisterError::NoSession`] on a child shell.
    pub fn set_hooks(
        &mut self,
        hooks: impl IntoIterator<Item = (HookName, Hook)>,
    ) -> Result<(), RegisterError> {
        let table = self
            .session
            .hooks
            .as_mut()
            .ok_or(RegisterError::NoSession)?;
        table.extend(hooks);
        Ok(())
    }

    /// Whether a hook named `name` is registered.
    pub fn has_hook(&self, name: &HookName) -> bool {
        self.hook(name).is_some()
    }

    /// The registered hook, for direct application inside a host command frame.
    pub fn hook(&self, name: &HookName) -> Option<&Hook> {
        self.session.hooks.as_ref()?.get(name)
    }

    /// Remove the hook named `name`, returning whether it was present.
    pub fn unregister_hook(&mut self, name: &HookName) -> bool {
        let table = self.session.hooks.as_mut();
        table.is_some_and(|t| t.remove(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::block_over;

    /// A name is registered once, and removed alone.
    #[test]
    fn a_hook_is_registered_and_removed_by_its_name() {
        let mut shell = crate::test_helper::core_shell();
        let register = |shell: &mut Shell, name: &HookName| {
            let body = block_over(&shell.env);
            shell.register_hook(name.clone(), body, HookSig::Block, DefaultPolicy::denied())
        };
        let gone = HookName::plugin("p", "key tab", 0);
        let kept = [
            HookName::plugin("p", "prompt", 1),
            HookName::plugin("q", "prompt", 2),
            HookName::session("prompt"),
        ];
        for name in kept.iter().chain([&gone]) {
            register(&mut shell, name).expect("a new name");
            assert!(matches!(
                register(&mut shell, name),
                Err(RegisterError::AlreadyRegistered { name: taken }) if taken == *name
            ));
        }
        assert!(shell.unregister_hook(&gone) && !shell.unregister_hook(&gone));
        assert!(!shell.has_hook(&gone) && kept.iter().all(|name| shell.has_hook(name)));
        // An aside shares the session's cancellation but has no hook table.
        let mut aside = shell.join_session();
        assert!(matches!(
            register(&mut aside, &gone),
            Err(RegisterError::NoSession)
        ));
        assert!(matches!(aside.set_hooks([]), Err(RegisterError::NoSession)));
    }
}
