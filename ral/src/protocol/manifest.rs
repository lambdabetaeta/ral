//! A plugin's manifest as the engine tells the host, and the keybinding
//! validation both ends run (SPEC §15.5).

use super::keys::{CTRL_X, KeyChord, builtin_action, parse_key_notation, reserved_action};
use ral_core::error::Error;
use ral_core::fact::{
    HostFailure, KeybindingFailure, KeybindingFailureGuardRegex, KeybindingFailureNotation,
    KeybindingFailureReservedAction, KeybindingFailureSequencePrefix,
    KeybindingFailureUnguardedBuiltinShadow, PluginFailure, RalFailure, Reason,
};
use ral_core::record;
use ral_core::shell::runtime::{Guard, HookEvent};

/// A manifest's first-order part: what the host needs to route keys and
/// fire hooks.  Handlers never cross; they stay registered engine-side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub(crate) name: String,
    pub(crate) hooks: Vec<HookEvent>,
    pub(crate) keybindings: Vec<KeySpec>,
}

record!(Manifest {
    name: "name",
    hooks: "hooks",
    keybindings: "keybindings",
});

/// One keybinding as the manifest spells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeySpec {
    pub(crate) key: String,
    pub(crate) guard: Guard,
}

record!(KeySpec {
    key: "key",
    guard: "guard",
});

/// One keybinding, validated.  `chords` is the parsed form of `key`: one
/// chord, or a sequence beginning with ctrl-x; `guard`, when present, is the
/// compiled `Guard::When` regex: the binding claims its keys only where it
/// matches the text left of the cursor, otherwise dispatch falls to the next
/// table entry or the editor's built-in action.
#[derive(Debug, Clone)]
pub(crate) struct KeyBinding {
    pub(crate) key: String,
    pub(crate) chords: Vec<KeyChord>,
    pub(crate) guard: Option<regex::Regex>,
}

impl KeySpec {
    /// The one validation both ends run: the installer, to refuse before the
    /// rc commits, and the host, because its router is what the binding must
    /// fit.
    pub(crate) fn bind(&self) -> Result<KeyBinding, KeybindingFailure> {
        let key = &self.key;
        let chords = parse_key_notation(key).map_err(|cause| {
            KeybindingFailure::Notation(KeybindingFailureNotation {
                key: key.clone(),
                cause,
            })
        })?;
        if let Some(action) = reserved_action(&chords) {
            return Err(KeybindingFailure::ReservedAction(
                KeybindingFailureReservedAction {
                    key: key.clone(),
                    action,
                },
            ));
        }
        if chords.len() > 1 && chords[0] != CTRL_X {
            return Err(KeybindingFailure::SequencePrefix(
                KeybindingFailureSequencePrefix { key: key.clone() },
            ));
        }
        let guard = match &self.guard {
            Guard::Always => None,
            Guard::When(pattern) => Some(regex::Regex::new(pattern).map_err(|error| {
                KeybindingFailure::GuardRegex(KeybindingFailureGuardRegex {
                    key: key.clone(),
                    pattern: pattern.clone(),
                    cause: ral_core::shell::builtins::util::regex_failure(pattern, &error).cause,
                })
            })?),
        };
        if guard.is_none()
            && let [chord] = chords.as_slice()
            && let Some(action) = builtin_action(*chord)
        {
            return Err(KeybindingFailure::UnguardedBuiltinShadow(
                KeybindingFailureUnguardedBuiltinShadow {
                    key: key.clone(),
                    action,
                },
            ));
        }
        Ok(KeyBinding {
            key: key.clone(),
            chords,
            guard,
        })
    }
}

pub(crate) fn refusal(cause: PluginFailure) -> Error {
    Error::new(Reason::Host(Box::new(HostFailure::Ral(
        RalFailure::Plugin(cause),
    ))))
}

pub(crate) fn keybinding_refusal(cause: KeybindingFailure) -> Error {
    Error::new(Reason::Host(Box::new(HostFailure::Ral(
        RalFailure::Keybinding(cause),
    ))))
}
