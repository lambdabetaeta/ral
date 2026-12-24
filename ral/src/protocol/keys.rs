//! Frontend-neutral key notation: the chords a plugin keybinding may bind, the
//! keys the frontend reserves, and the built-in action each plain key carries.

use super::failure::{
    BuiltinKeyAction, KeyModifier, KeyNotationFailure, ReservedKeyAction, TerminalKeyAlias,
};

/// A frontend-neutral key name: the subset of keys a plugin keybinding may
/// bind, exactly the notations [`parse_key_notation`] accepts.  Each editor
/// backend adapts these to its own event type at its boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyName {
    Char(char),
    Tab,
    Enter,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Delete,
    Backspace,
    F(u8),
}

/// A frontend-neutral key chord: a [`KeyName`] plus the ctrl/alt/shift
/// modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyChord {
    pub(crate) name: KeyName,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
}

/// Plain ctrl-x, the prefix rustyline leaves free for key sequences.
pub(crate) const CTRL_X: KeyChord = ctrl('x');

/// Parse a key notation into frontend-neutral [`KeyChord`]s, one per
/// space-separated chord:
///
/// ```text
/// notation := chord (' '+ chord)*
/// chord    := (modifier '-')* key        each modifier at most once, any order
/// modifier := ctrl | alt | shift
/// key      := one character | f1…f12 | space | tab | enter | escape | up
///           | down | left | right | home | end | delete | backspace
/// ```
///
/// A modifier is stripped only while something follows its dash, so `ctrl--`
/// is ctrl with `-`.  Spellings a terminal cannot tell from another key are
/// refused, with the one to use: `shift` with a character, `ctrl` with an
/// uppercase letter, `ctrl-h`, `ctrl-i`, `ctrl-m` and `ctrl-[` (backspace,
/// tab, enter, escape), and a control character as the key.  The error names
/// the offending text, not the notation it came from.
pub(crate) fn parse_key_notation(key: &str) -> Result<Vec<KeyChord>, KeyNotationFailure> {
    const MODIFIERS: [&str; 3] = ["ctrl", "alt", "shift"];
    const NAMED: &[(&str, KeyName)] = &[
        ("space", KeyName::Char(' ')),
        ("tab", KeyName::Tab),
        ("enter", KeyName::Enter),
        ("escape", KeyName::Escape),
        ("up", KeyName::Up),
        ("down", KeyName::Down),
        ("left", KeyName::Left),
        ("right", KeyName::Right),
        ("home", KeyName::Home),
        ("end", KeyName::End),
        ("delete", KeyName::Delete),
        ("backspace", KeyName::Backspace),
        ("f1", KeyName::F(1)),
        ("f2", KeyName::F(2)),
        ("f3", KeyName::F(3)),
        ("f4", KeyName::F(4)),
        ("f5", KeyName::F(5)),
        ("f6", KeyName::F(6)),
        ("f7", KeyName::F(7)),
        ("f8", KeyName::F(8)),
        ("f9", KeyName::F(9)),
        ("f10", KeyName::F(10)),
        ("f11", KeyName::F(11)),
        ("f12", KeyName::F(12)),
    ];
    // A terminal sends the same byte for these with `ctrl-` as for the named key.
    const ALIASED: [(char, TerminalKeyAlias); 5] = [
        (' ', TerminalKeyAlias::CtrlAt),
        ('h', TerminalKeyAlias::Backspace),
        ('i', TerminalKeyAlias::Tab),
        ('m', TerminalKeyAlias::Enter),
        ('[', TerminalKeyAlias::Escape),
    ];
    if key.trim().is_empty() {
        return Err(KeyNotationFailure::Empty);
    }
    key.split_whitespace()
        .map(|chord| {
            let (mut rest, mut mods) = (chord, [false; 3]);
            while let Some((i, tail)) = MODIFIERS.iter().enumerate().find_map(|(i, m)| {
                let tail = rest.strip_prefix(m)?.strip_prefix('-')?;
                (!tail.is_empty()).then_some((i, tail))
            }) {
                if std::mem::replace(&mut mods[i], true) {
                    return Err(KeyNotationFailure::DuplicateModifier {
                        chord: chord.into(),
                        modifier: [KeyModifier::Ctrl, KeyModifier::Alt, KeyModifier::Shift][i],
                    });
                }
                rest = tail;
            }
            let [ctrl, alt, shift] = mods;
            let mut chars = rest.chars();
            let name = match (chars.next(), chars.next()) {
                (Some(c), None) => KeyName::Char(c),
                _ => NAMED
                    .iter()
                    .find_map(|&(n, name)| (n == rest).then_some(name))
                    .ok_or_else(|| KeyNotationFailure::UnknownKey(rest.into()))?,
            };
            if let KeyName::Char(c) = name {
                if c.is_control() {
                    return Err(KeyNotationFailure::ControlCharacter(c.to_string()));
                }
                if shift {
                    return Err(KeyNotationFailure::ShiftedCharacter {
                        chord: chord.into(),
                        character: c,
                        control: ctrl,
                        alt,
                    });
                }
                if ctrl && c.is_uppercase() {
                    return Err(KeyNotationFailure::UppercaseControl {
                        chord: chord.into(),
                        character: c,
                        alt,
                    });
                }
                if ctrl && let Some(&(_, alias)) = ALIASED.iter().find(|&&(a, _)| a == c) {
                    return Err(KeyNotationFailure::TerminalAlias {
                        chord: chord.into(),
                        alt,
                        alias,
                    });
                }
            }
            Ok(KeyChord {
                name,
                ctrl,
                alt,
                shift,
            })
        })
        .collect()
}

/// A plain ctrl chord on `c`.
const fn ctrl(c: char) -> KeyChord {
    KeyChord {
        name: KeyName::Char(c),
        ctrl: true,
        alt: false,
        shift: false,
    }
}

/// What a [`FRONTEND_KEYS`] key does: the reserved actions the frontend
/// itself binds.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FrontendKeyAction {
    Newline,
    ExternalEditor,
}

impl From<FrontendKeyAction> for ReservedKeyAction {
    fn from(action: FrontendKeyAction) -> Self {
        match action {
            FrontendKeyAction::Newline => Self::Newline,
            FrontendKeyAction::ExternalEditor => Self::ExternalEditor,
        }
    }
}

/// The frontend's own keys: the frontend binds exactly these, after the
/// plugins' keys, and [`reserved_action`] refuses them to plugins.
pub(crate) const FRONTEND_KEYS: [(&[KeyChord], FrontendKeyAction); 5] = [
    (&[ctrl('j')], FrontendKeyAction::Newline),
    (
        &[KeyChord {
            name: KeyName::Enter,
            ctrl: false,
            alt: false,
            shift: true,
        }],
        FrontendKeyAction::Newline,
    ),
    (
        &[KeyChord {
            name: KeyName::Enter,
            ctrl: false,
            alt: true,
            shift: false,
        }],
        FrontendKeyAction::Newline,
    ),
    (&[ctrl('g')], FrontendKeyAction::ExternalEditor),
    (&[CTRL_X, ctrl('e')], FrontendKeyAction::ExternalEditor),
];

/// Why a key is off-limits to plugins entirely, guard or not; the installer
/// refuses it before the rc commits.  Interrupt and EOF are the session's
/// escape hatches: a wedged handler on either would leave no way to stop it or
/// leave the shell.  A [`FRONTEND_KEYS`] sequence, or one that is a prefix of
/// it or has it as a prefix, would never fire: rustyline's trie lets the
/// shorter shadow the longer.
pub(crate) fn reserved_action(chords: &[KeyChord]) -> Option<ReservedKeyAction> {
    let escape = |chord: &KeyChord| match (chord.name, chord.ctrl && !(chord.alt || chord.shift)) {
        (KeyName::Char('c'), true) => Some(ReservedKeyAction::Interrupt),
        (KeyName::Char('d'), true) => Some(ReservedKeyAction::EndOfFile),
        _ => None,
    };
    chords.iter().find_map(escape).or_else(|| {
        FRONTEND_KEYS
            .iter()
            .find(|(keys, _)| keys.starts_with(chords) || chords.starts_with(keys))
            .map(|&(_, action)| action.into())
    })
}

/// The ral-owned built-in action at the dispatch table's tail for `chord`,
/// if any.  Every unmodified key except F1–F12 carries one — typing,
/// movement, deletion, completion, history, accept-line — so an unguarded
/// binding there would shadow it on every press and the manifest requires a
/// guard.  Modified chords and function keys carry none: they hold at most
/// an underlying editor default, which a plugin may replace outright.
pub(crate) fn builtin_action(chord: KeyChord) -> Option<BuiltinKeyAction> {
    if chord.ctrl || chord.alt || chord.shift {
        return None;
    }
    match chord.name {
        KeyName::Char(_) => Some(BuiltinKeyAction::TextInsertion),
        KeyName::Tab => Some(BuiltinKeyAction::Completion),
        KeyName::Enter => Some(BuiltinKeyAction::AcceptLine),
        KeyName::Escape => Some(BuiltinKeyAction::KeymapEscape),
        KeyName::Up | KeyName::Down => Some(BuiltinKeyAction::HistoryNavigation),
        KeyName::Left | KeyName::Right | KeyName::Home | KeyName::End => {
            Some(BuiltinKeyAction::CursorMovement)
        }
        KeyName::Backspace | KeyName::Delete => Some(BuiltinKeyAction::Deletion),
        KeyName::F(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_has_one_spelling() {
        use crate::protocol::failure::{KeybindingFailure, RalFailure};
        use ral_core::fact::HostCause as _;
        for key in ["f01", "f+1", "f0", "f13"] {
            assert_eq!(
                parse_key_notation(key),
                Err(KeyNotationFailure::UnknownKey(key.into())),
                "{key}"
            );
        }
        let refused = RalFailure::Keybinding(KeybindingFailure::Notation {
            key: "ctrl-É".into(),
            cause: parse_key_notation("ctrl-É").unwrap_err(),
        });
        assert_eq!(refused.advice(), ["did you mean 'ctrl-é'?"]);
    }

    #[test]
    fn parse_key_notation_yields_neutral_chords() {
        use KeyName::*;
        for (key, name, ctrl, alt, shift) in [
            ("tab", Tab, false, false, false),
            ("t", Char('t'), false, false, false),
            ("f5", F(5), false, false, false),
            ("shift-f5", F(5), false, false, true),
            ("alt-enter", Enter, false, true, false),
            ("ctrl-alt-x", Char('x'), true, true, false),
            ("alt-ctrl-x", Char('x'), true, true, false),
            ("ctrl--", Char('-'), true, false, false),
            ("space", Char(' '), false, false, false),
        ] {
            let chord = KeyChord {
                name,
                ctrl,
                alt,
                shift,
            };
            assert_eq!(parse_key_notation(key), Ok(vec![chord]), "{key}");
        }
        assert_eq!(
            parse_key_notation("ctrl-x  ctrl-e"),
            Ok(vec![ctrl('x'), ctrl('e')])
        );
    }

    /// Each refusal names the offending text, and says what is wanted.
    #[test]
    fn parse_key_notation_refuses_with_the_offending_text() {
        use KeyNotationFailure::*;
        let shifted = |chord: &str, character, control, alt| ShiftedCharacter {
            chord: chord.into(),
            character,
            control,
            alt,
        };
        let uppercase = |chord: &str, character, alt| UppercaseControl {
            chord: chord.into(),
            character,
            alt,
        };
        let aliased = |chord: &str, alias, alt| TerminalAlias {
            chord: chord.into(),
            alias,
            alt,
        };
        for (key, refusal) in [
            ("   ", Empty),
            ("hyper-x", UnknownKey("hyper-x".into())),
            ("f13", UnknownKey("f13".into())),
            ("ctrl-", UnknownKey("ctrl-".into())),
            (
                "ctrl-x alt-ctrl-alt-y",
                DuplicateModifier {
                    chord: "alt-ctrl-alt-y".into(),
                    modifier: KeyModifier::Alt,
                },
            ),
            ("shift-1", shifted("shift-1", '1', false, false)),
            ("alt-shift-a", shifted("alt-shift-a", 'a', false, true)),
            ("ctrl-shift-a", shifted("ctrl-shift-a", 'a', true, false)),
            ("ctrl-C", uppercase("ctrl-C", 'C', false)),
            ("alt-ctrl-H", uppercase("alt-ctrl-H", 'H', true)),
            ("ctrl-i", aliased("ctrl-i", TerminalKeyAlias::Tab, false)),
            (
                "ctrl-space",
                aliased("ctrl-space", TerminalKeyAlias::CtrlAt, false),
            ),
            ("ctrl-m", aliased("ctrl-m", TerminalKeyAlias::Enter, false)),
            ("ctrl-[", aliased("ctrl-[", TerminalKeyAlias::Escape, false)),
            (
                "alt-ctrl-h",
                aliased("alt-ctrl-h", TerminalKeyAlias::Backspace, true),
            ),
            ("ctrl-\u{1b}", ControlCharacter("\u{1b}".into())),
        ] {
            assert_eq!(parse_key_notation(key), Err(refusal), "{key:?}");
        }
    }
}
