//! A plugin's hooks as the engine tells the host, and the keybinding
//! validation both ends run (SPEC §15.5).

use super::failure::{KeybindingFailure, RalFailure};
use super::keys::{CTRL_X, KeyChord, builtin_action, parse_key_notation, reserved_action};
use ral_core::data::datum::UnsignedInt;
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::shell::runtime::{Guard, HookEvent, HookName};
use ral_core::{record, variant};

/// A plugin's hook, the `at`th among all of them: what fires it.  `place` is
/// its plugin's in `plugins:`, which `plugin`, a name for messages, need not
/// tell apart.  Its handler stays in the engine, under [`Self::name`].
#[derive(Debug, Clone)]
pub(crate) struct PluginHook {
    pub(crate) plugin: String,
    pub(crate) place: UnsignedInt<usize>,
    pub(crate) at: UnsignedInt<u64>,
    pub(crate) on: Trigger,
}

record!(typed PluginHook {
    plugin: "plugin",
    place: "place",
    at: "at",
    on: "on",
});

impl PluginHook {
    pub(crate) fn name(&self) -> HookName {
        let hook = match &self.on {
            Trigger::Event(event) => <&str>::from(*event).to_owned(),
            Trigger::Key(spec) => format!("key {}", spec.key),
        };
        HookName::plugin(&self.plugin, hook, self.at.0)
    }

    /// Whether the handler is passed the line being edited.
    pub(crate) fn sees_the_line(&self) -> bool {
        matches!(
            self.on,
            Trigger::Key(_) | Trigger::Event(HookEvent::BufferChange | HookEvent::Complete)
        )
    }
}

/// What fires a hook.
#[derive(Debug, Clone)]
pub(crate) enum Trigger {
    Event(HookEvent),
    Key(KeySpec),
}

variant!(typed Trigger {
    Event(HookEvent): "event",
    Key(KeySpec): "key",
});

/// One keybinding as the manifest spells it.
#[derive(Debug, Clone)]
pub(crate) struct KeySpec {
    pub(crate) key: String,
    pub(crate) guard: Guard,
}

record!(typed KeySpec {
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
    /// The one validation both ends run: the engine refuses by it before it
    /// installs anything, so the host's own cannot fail.
    pub(crate) fn bind(&self) -> Result<KeyBinding, KeybindingFailure> {
        let key = &self.key;
        let chords = parse_key_notation(key).map_err(|cause| KeybindingFailure::Notation {
            key: key.clone(),
            cause,
        })?;
        if let Some(action) = reserved_action(&chords) {
            return Err(KeybindingFailure::ReservedAction {
                key: key.clone(),
                action,
            });
        }
        if chords.len() > 1 && chords[0] != CTRL_X {
            return Err(KeybindingFailure::SequencePrefix(key.clone()));
        }
        let guard =
            match &self.guard {
                Guard::Always => None,
                Guard::When(pattern) => Some(regex::Regex::new(pattern).map_err(|error| {
                    KeybindingFailure::GuardRegex {
                        key: key.clone(),
                        pattern: pattern.clone(),
                        cause: ral_core::shell::builtins::util::regex_failure(pattern, &error)
                            .cause,
                    }
                })?),
            };
        if guard.is_none()
            && let [chord] = chords.as_slice()
            && let Some(action) = builtin_action(*chord)
        {
            return Err(KeybindingFailure::UnguardedBuiltinShadow {
                key: key.clone(),
                action,
            });
        }
        Ok(KeyBinding {
            key: key.clone(),
            chords,
            guard,
        })
    }
}

pub(crate) fn keybinding_refusal(cause: KeybindingFailure) -> Error {
    Error::new(Reason::host(&RalFailure::Keybinding(cause)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::failure::BuiltinKeyAction;

    /// One binding of `key`, guarded by the pattern `when` if any.
    fn bound(key: &str, when: Option<&str>) -> Result<KeyBinding, Error> {
        let guard = when.map_or(Guard::Always, |pattern| Guard::When(pattern.into()));
        let key = key.into();
        KeySpec { key, guard }.bind().map_err(keybinding_refusal)
    }

    #[test]
    fn a_binding_may_take_what_the_editor_leaves_or_guards() {
        for (key, when) in [
            ("ctrl-t", None),
            ("enter", Some("^git ")),
            ("shift-f5", None),
            // Another modifier frees a reserved chord, and plain ctrl-x opens a
            // sequence.
            ("ctrl-alt-c", None),
            ("ctrl-x ctrl-f", None),
        ] {
            assert!(bound(key, when).is_ok(), "{key}");
        }
    }

    /// Interrupt, EOF and the frontend's own keys, and the sequences that
    /// extend or are extended by them, are reserved, guard or not.
    #[test]
    fn a_binding_that_shadows_the_editor_is_refused_naming_its_key() {
        for (key, action) in [
            ("tab", BuiltinKeyAction::Completion),
            ("enter", BuiltinKeyAction::AcceptLine),
            ("up", BuiltinKeyAction::HistoryNavigation),
            ("t", BuiltinKeyAction::TextInsertion),
            ("space", BuiltinKeyAction::TextInsertion),
        ] {
            let error = bound(key, None).unwrap_err();
            let expected = KeybindingFailure::UnguardedBuiltinShadow {
                key: key.into(),
                action,
            };
            assert_eq!(error.reason, keybinding_refusal(expected).reason);
        }
        for (key, when, says) in [
            ("ctrl-c", Some("x"), "reserved"),
            ("ctrl-d", None, "reserved"),
            ("ctrl-g", None, "reserved"),
            ("shift-enter", None, "reserved"),
            ("ctrl-x", Some("x"), "reserved"),
            ("ctrl-x ctrl-e", None, "reserved"),
            ("ctrl-x ctrl-e ctrl-f", None, "reserved"),
            ("ctrl-t", Some("("), "guard"),
        ] {
            let error = bound(key, when).unwrap_err();
            let error = error.describe();
            assert!(
                error.contains(key) && error.contains(says),
                "{key}: {error}"
            );
        }
        for key in ["escape escape", "ctrl-alt-x y"] {
            let error = bound(key, Some("x")).unwrap_err();
            let expected = KeybindingFailure::SequencePrefix(key.into());
            assert_eq!(error.reason, keybinding_refusal(expected).reason);
        }
    }
}
