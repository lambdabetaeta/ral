//! The hook table: a session-lived namespace of named run roots the host
//! (rc file, plugin loader) registers and the engine dispatches at lifecycle
//! moments — prompt render, startup, plugin events, keybindings.
//!
//! A hook is a function the host already holds — a compiled block or lambda,
//! or a builtin; running one is a `Program::Hook` dispatch through
//! [`Shell::run`],
//! which looks it up here and applies it. The table is a namespace apart from
//! the lexical scope and the handler stack: a hook is never resolved by
//! `$name` and never consulted at command position.

use crate::fact::{HookRegistrationFailure, HookSignature, Reason, StateFailure, ValueShape};
use crate::io::RunIo;
use crate::process::RequestedTerminalAccess;
use crate::protocol::HookName;
use crate::shell::runtime::{Shell, Value, View};

use std::collections::{HashMap, hash_map::Entry};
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
/// [`Shell::run`] applies it over the dispatching request: `terminal` replaces
/// the requested authority, `io` can only tighten it to capture, and `aside`
/// runs it on [`Shell::join_session`], so nothing it does flows back.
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

    pub const fn denied_capture() -> Self {
        Self {
            io: RunIo::Capture,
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
    /// The registration gate: `value` must be a block or a native, and a
    /// native must take `sig`'s remaining arity. The registering host supplies
    /// a block of the slot's type; nothing here checks it.
    ///
    /// # Errors
    /// [`RegisterError::NotFunction`] if it is neither,
    /// [`RegisterError::ArityMismatch`] if a native's remaining arity differs.
    pub fn vet(
        name: &HookName,
        value: Value,
        sig: HookSig,
        policy: DefaultPolicy,
    ) -> Result<Self, RegisterError> {
        let expected = sig.expected_arity();
        match value.view() {
            View::Builtin { entry, supplied } => {
                let actual = entry.decl.fixed_arity() - supplied.len();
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
                name: name.into(),
                actual: *actual,
            },
            RegisterError::ArityMismatch {
                name,
                expected,
                actual,
                signature,
            } => HookRegistrationFailure::Arity {
                name: name.into(),
                expected: (*expected).into(),
                actual: (*actual).into(),
                signature: signature.clone(),
            },
            RegisterError::AlreadyRegistered { name } => {
                HookRegistrationFailure::AlreadyRegistered(name.into())
            }
            RegisterError::NoSession => HookRegistrationFailure::NoSession,
        };
        Self::State(Box::new(StateFailure::HookRegistration(failure)))
    }
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&Reason::from(self).describe())
    }
}

// ── The session's hook table ────────────────────────────────────────────

/// What the booted session owns: its hooks.
#[derive(Debug, Default)]
pub(crate) struct HookTable {
    hooks: HashMap<HookName, Hook>,
}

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
        let Entry::Vacant(slot) = table.hooks.entry(name.clone()) else {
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
        table.hooks.extend(hooks);
        Ok(())
    }

    /// Whether a hook named `name` is registered.
    pub fn has_hook(&self, name: &HookName) -> bool {
        self.hook(name).is_some()
    }

    /// The hook registered under `name`, for a host applying it directly
    /// inside an existing command frame rather than through hook dispatch.
    pub fn hook(&self, name: &HookName) -> Option<&Hook> {
        self.session.hooks.as_ref()?.hooks.get(name)
    }

    /// Remove one hook by name, reporting whether it was there — the inverse of
    /// [`Self::register_hook`] for a spent one-shot entry point, such as the
    /// boot hook.
    pub fn unregister_hook(&mut self, name: &HookName) -> bool {
        let table = self.session.hooks.as_mut();
        table.is_some_and(|t| t.hooks.remove(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::block_over;

    fn prompt() -> HookName {
        HookName::session("prompt")
    }

    fn register(shell: &mut Shell, name: HookName) -> Result<(), RegisterError> {
        let body = block_over(&shell.env);
        shell.register_hook(name, body, HookSig::Block, DefaultPolicy::denied())
    }

    #[test]
    fn a_partial_native_hook_uses_its_remaining_arity() {
        let mut shell = crate::test_helper::core_shell();
        let entry = shell.lookup_builtin("has").expect("has builtin");
        let native = crate::shell::evaluator::machine::apply(
            &Value::builtin(entry.into()),
            vec![Value::EMPTY_MAP],
            &crate::shell::runtime::Mooring::adrift(),
            &mut shell,
        )
        .expect("one argument leaves a partial builtin");
        Hook::vet(
            &prompt(),
            native.clone(),
            HookSig::Hook {
                kind: "test".into(),
            },
            DefaultPolicy::denied(),
        )
        .expect("one held argument leaves a one-argument hook");
        assert!(matches!(
            Hook::vet(&prompt(), native, HookSig::Block, DefaultPolicy::denied()),
            Err(RegisterError::ArityMismatch {
                expected: 0,
                actual: 1,
                ..
            })
        ));
    }

    #[test]
    fn a_name_registers_once() {
        let mut shell = crate::test_helper::core_shell();
        register(&mut shell, prompt()).expect("first registration");
        assert!(matches!(
            register(&mut shell, prompt()),
            Err(RegisterError::AlreadyRegistered { name }) if name == prompt()
        ));
        assert!(shell.has_hook(&prompt()));
    }

    /// An aside shares no session, so none of the session verbs apply.
    #[test]
    fn a_child_shell_has_no_session_to_keep_hooks() {
        let parent = crate::test_helper::core_shell();
        let hook = Hook::vet(
            &prompt(),
            block_over(&parent.env),
            HookSig::Block,
            DefaultPolicy::denied(),
        )
        .expect("vet");
        let mut aside = parent.join_session();
        assert!(matches!(
            register(&mut aside, prompt()),
            Err(RegisterError::NoSession)
        ));
        assert!(matches!(
            aside.set_hooks([(prompt(), hook)]),
            Err(RegisterError::NoSession)
        ));
    }
}
