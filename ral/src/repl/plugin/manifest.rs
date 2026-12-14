//! Plugin manifests: the rc's `plugins:` elements, of the manifest's type
//! (SPEC §15.5).
//!
//! The installer parses a manifest into the first-order [`Manifest`] the host
//! is told, plus the closures it vets and commits itself; the host
//! re-validates the manifest into a [`LoadedPlugin`].

use super::HookHealth;
use super::router::{CTRL_X, KeyChord, builtin_action, parse_key_notation, reserved_action};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::{
    HostFailure, KeybindingFailure, KeybindingFailureGuardRegex, KeybindingFailureNotation,
    KeybindingFailureReservedAction, KeybindingFailureSequencePrefix,
    KeybindingFailureUnguardedBuiltinShadow, PluginFailure, PluginFailureRepeatedHook, RalFailure,
    Reason,
};
use ral_core::shell::runtime::{Guard, HookEvent};
use ral_core::{VClosRef, ValClos, View, record};
use std::collections::HashMap;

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

/// A loaded plugin, as the host keeps it.  Hooks fire from the editor loop;
/// keybindings register against rustyline on the next sync.  `state_cell` is
/// the plugin's persistent state, read and updated via `_ed-state`.
///
/// Plugins run with host authority — the manifest cannot narrow it.  A
/// `capabilities:` key is rejected statically rather than accepted and
/// ignored, so a plugin author cannot mistake the declaration for
/// confinement; to confine a plugin invocation, wrap it in `grant { ... }`.
#[derive(Debug, Clone)]
pub(crate) struct LoadedPlugin {
    pub(crate) name: String,
    /// The hook events this plugin registered.  The handler values
    /// themselves live only in the engine's hook table.
    pub(crate) hooks: Vec<HookEvent>,
    pub(crate) keybindings: Vec<KeyBinding>,
    pub(crate) state_cell: Option<FOValue>,
    /// Circuit-breaker state of this plugin's braked hooks, by event.
    pub(crate) health: HashMap<HookEvent, HookHealth>,
}

impl LoadedPlugin {
    /// The host's record of `manifest`, its keybindings re-validated.
    pub(crate) fn admit(manifest: Manifest) -> Result<Self, KeybindingFailure> {
        Ok(Self {
            keybindings: manifest
                .keybindings
                .iter()
                .map(KeySpec::bind)
                .collect::<Result<_, _>>()?,
            name: manifest.name,
            hooks: manifest.hooks,
            state_cell: None,
            health: HashMap::new(),
        })
    }
}

pub(super) fn keybinding_refusal(cause: KeybindingFailure) -> Error {
    Error::new(Reason::Host(Box::new(HostFailure::Ral(
        RalFailure::Keybinding(cause),
    ))))
}

/// Why a manifest's shape needs no check here.
const TYPED: &str = "the rc's type holds every manifest (SPEC §15.5)";

/// A manifest's handlers, unvetted: its hooks' and its keybindings' in the
/// order of [`Manifest::hooks`] and [`Manifest::keybindings`], then its named
/// handlers.
pub(super) type Closures = (Vec<ValClos>, Vec<ValClos>, Vec<(String, ValClos)>);

/// Split a manifest into the first-order part the host is told and its
/// closures, refusing an event listed twice and an ill-formed keybinding.
pub(super) fn parse(value: VClosRef<'_>) -> Result<(Manifest, Closures), Error> {
    let View::Map(fields) = value.view() else {
        unreachable!("{TYPED}")
    };
    let field = |label| fields.get(label).unwrap_or_else(|| unreachable!("{TYPED}"));
    let View::String(name) = field("name").view() else {
        unreachable!("{TYPED}")
    };
    let name = name.to_string();
    let (hooks, hook_closures) = parse_hooks(&name, field("hooks"))?;
    let (keybindings, keybinding_closures) = parse_keybindings(field("keybindings"))
        .map_err(|e| e.with_context(format!("plugin '{name}'")))?;
    let View::Map(handlers) = field("handlers").view() else {
        unreachable!("{TYPED}")
    };
    let handlers = handlers
        .iter()
        .map(|(handler, value)| (handler.to_owned(), value.into_owned()))
        .collect();
    let manifest = Manifest {
        name,
        hooks,
        keybindings,
    };
    Ok((manifest, (hook_closures, keybinding_closures, handlers)))
}

/// Each `` `event handler `` of `hooks:`, an event at most once.
fn parse_hooks(plugin: &str, hooks: VClosRef<'_>) -> Result<(Vec<HookEvent>, Vec<ValClos>), Error> {
    let View::List(hooks) = hooks.view() else {
        unreachable!("{TYPED}")
    };
    hooks.iter().try_fold(
        (Vec::new(), Vec::new()),
        |(mut events, mut closures), hook| {
            let View::Variant { label, payload } = hook.view() else {
                unreachable!("{TYPED}")
            };
            let event = label
                .as_ref()
                .parse::<HookEvent>()
                .unwrap_or_else(|_| unreachable!("{TYPED}"));
            if events.contains(&event) {
                return Err(super::refusal(PluginFailure::RepeatedHook(
                    PluginFailureRepeatedHook {
                        plugin: plugin.into(),
                        event: <&str>::from(event).into(),
                    },
                )));
            }
            events.push(event);
            closures.push(payload.into_owned());
            Ok((events, closures))
        },
    )
}

/// Each binding of `keybindings:`, its key and guard bound as the host will.
fn parse_keybindings(entries: VClosRef<'_>) -> Result<(Vec<KeySpec>, Vec<ValClos>), Error> {
    let View::List(entries) = entries.view() else {
        unreachable!("{TYPED}")
    };
    entries
        .iter()
        .map(|entry| {
            let View::Map(entry) = entry.view() else {
                unreachable!("{TYPED}")
            };
            let field = |label| entry.get(label).unwrap_or_else(|| unreachable!("{TYPED}"));
            let View::String(key) = field("key").view() else {
                unreachable!("{TYPED}")
            };
            let guard = FOValue::try_from(field("guard"))
                .ok()
                .and_then(|data| Guard::decode(&data).ok())
                .unwrap_or_else(|| unreachable!("{TYPED}"));
            let spec = KeySpec {
                key: key.to_string(),
                guard,
            };
            spec.bind().map_err(keybinding_refusal)?;
            Ok((spec, field("handler").into_owned()))
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::ir::Env;
    use std::sync::Arc;

    fn keybinding_reason(error: &Error) -> &KeybindingFailure {
        let Reason::Host(host) = &error.reason else {
            panic!("expected host refusal")
        };
        let HostFailure::Ral(RalFailure::Keybinding(cause)) = host.as_ref() else {
            panic!("expected keybinding refusal")
        };
        assert_eq!(error.hints(), []);
        assert!(error.context().is_none());
        cause
    }

    #[test]
    fn a_literal_manifest_keeps_its_handlers_captures() {
        let mut shell = ral_core::test_helper::core_shell();
        let value = crate::repl::eval(
            &mut shell,
            "let message = 'kept'; return [name: p, handlers: [:, custom: { |args| return $message }], hooks: [`prompt { |_event| return $message }], keybindings: [[key: ctrl-t, guard: `always, handler: { |_event| return $message }]]]",
        );
        let (manifest, (hooks, keybindings, handlers)) = parse(VClosRef::from(&value)).unwrap();
        assert_eq!(manifest.name, "p");
        assert_eq!(manifest.hooks, [HookEvent::Prompt]);
        assert_eq!(manifest.keybindings.len(), 1);
        let mut shell = ral_core::test_helper::core_shell();
        for handler in hooks
            .into_iter()
            .chain(keybindings)
            .chain(handlers.into_iter().map(|(_, handler)| handler))
        {
            let result = ral_core::shell::evaluator::apply(
                &handler,
                vec![ValClos::UNIT],
                &ral_core::shell::runtime::Mooring::adrift(),
                &mut shell,
            )
            .unwrap();
            assert_eq!(result, ValClos::string("kept"));
        }
    }

    /// A closed block handler for well-formed keybinding entries.
    fn dummy_block() -> ValClos {
        ValClos::thunk(
            Arc::new(ral_core::source::Spanned::synthetic(
                ral_core::ir::CompKind::Return(ral_core::ir::Val::Unit),
            )),
            &Env::EMPTY,
        )
    }

    fn parse_entry(entry: &ValClos) -> Result<(Vec<KeySpec>, Vec<ValClos>), Error> {
        parse_keybindings(VClosRef::from(&ValClos::list(vec![entry.clone()])))
    }

    fn keybinding_entry(key: &str, guard: Guard) -> ValClos {
        ValClos::map(vec![
            ("key".into(), ValClos::string(key)),
            ("handler".into(), dummy_block()),
            ("guard".into(), ValClos::from(guard.encode())),
        ])
    }

    fn when(pattern: &str) -> Guard {
        Guard::When(pattern.into())
    }

    /// An invalid guard regex is a load error naming the key.
    #[test]
    fn invalid_guard_regex_is_load_error() {
        let err = parse_entry(&keybinding_entry("ctrl-t", when("(")))
            .expect_err("malformed regex must be rejected");
        assert!(
            err.describe().contains("ctrl-t") && err.describe().contains("guard"),
            "error should name the key and the guard, got: {}",
            err.describe()
        );
    }

    /// An unguarded binding on a chord with a ral-owned built-in action is
    /// rejected — tab/completion is one instance of the general rule.
    #[test]
    fn unguarded_builtin_chord_is_load_error() {
        use ral_core::fact::BuiltinKeyAction;
        for (key, action) in [
            ("tab", BuiltinKeyAction::Completion),
            ("enter", BuiltinKeyAction::AcceptLine),
            ("up", BuiltinKeyAction::HistoryNavigation),
            ("t", BuiltinKeyAction::TextInsertion),
        ] {
            let err = parse_entry(&keybinding_entry(key, Guard::Always)).unwrap_err();
            assert_eq!(
                keybinding_reason(&err),
                &KeybindingFailure::UnguardedBuiltinShadow(
                    KeybindingFailureUnguardedBuiltinShadow {
                        key: key.into(),
                        action
                    }
                )
            );
            assert!(
                err.reason
                    .advice()
                    .iter()
                    .any(|hint| hint.contains("guard"))
            );
        }
    }

    /// The same chords parse with a guard: they compose with the built-in
    /// tail instead of shadowing it.
    #[test]
    fn guarded_builtin_chord_parses() {
        let (out, _) =
            parse_entry(&keybinding_entry("enter", when(r"^git "))).expect("guarded enter parses");
        assert_eq!(out.len(), 1);
    }

    /// Interrupt, EOF and the frontend's own keys, and sequences that extend
    /// or are extended by them, are reserved outright — a guard does not help.
    #[test]
    fn reserved_chords_are_rejected_guard_or_not() {
        for (key, guard) in [
            ("ctrl-c", when(r"\S")),
            ("ctrl-d", Guard::Always),
            ("ctrl-g", Guard::Always),
            ("ctrl-j", when(r"\S")),
            ("shift-enter", Guard::Always),
            ("alt-enter", when(r"\S")),
            ("ctrl-x ctrl-e", Guard::Always),
            ("ctrl-x", when(r"\S")),
            ("ctrl-x ctrl-e ctrl-f", Guard::Always),
        ] {
            let err = parse_entry(&keybinding_entry(key, guard))
                .expect_err("reserved chord must be rejected");
            assert!(
                err.describe().contains(key) && err.describe().contains("reserved"),
                "error should name the key as reserved, got: {}",
                err.describe()
            );
        }
    }

    /// A key sequence begins with plain ctrl-x, the prefix the editor leaves
    /// free; anything else is refused, guard or not.
    #[test]
    fn key_sequences_begin_with_ctrl_x() {
        let (out, _) = parse_entry(&keybinding_entry("ctrl-x ctrl-f", Guard::Always)).unwrap();
        assert_eq!(out.len(), 1);
        for key in ["escape escape", "ctrl-alt-x y"] {
            let err = parse_entry(&keybinding_entry(key, when("x"))).unwrap_err();
            assert_eq!(
                keybinding_reason(&err),
                &KeybindingFailure::SequencePrefix(KeybindingFailureSequencePrefix {
                    key: key.into()
                })
            );
            assert!(
                err.reason
                    .advice()
                    .iter()
                    .any(|hint| hint.contains("ctrl-x"))
            );
        }
    }

    /// Shift applies to named keys; for a character the shifted character is
    /// itself the key.
    #[test]
    fn shift_with_a_character_is_load_error() {
        let err = parse_entry(&keybinding_entry("shift-a", when("x"))).unwrap_err();
        assert!(
            matches!(keybinding_reason(&err), KeybindingFailure::Notation(KeybindingFailureNotation { cause: ral_core::fact::KeyNotationFailure::ShiftedCharacter(fact), .. }) if fact.character == "a" && !fact.control && !fact.alt)
        );
        assert!(err.reason.advice().iter().any(|hint| hint.contains("'A'")));
        parse_entry(&keybinding_entry("shift-f5", Guard::Always)).unwrap();
    }

    /// Reserved means exactly ctrl-c / ctrl-d: another modifier frees the chord.
    #[test]
    fn ctrl_alt_c_is_not_reserved() {
        parse_entry(&keybinding_entry("ctrl-alt-c", Guard::Always))
            .expect("ctrl-alt-c binds unguarded");
    }
}
