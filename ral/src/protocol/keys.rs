//! Frontend-neutral key notation: the chords a plugin keybinding may bind, the
//! keys the frontend reserves, and the built-in action each plain key carries.

use super::failure::{
    BuiltinKeyAction, KeyModifier, KeyNotationFailure, KeyNotationFailureControlCharacter,
    KeyNotationFailureDuplicateModifier, KeyNotationFailureShiftedCharacter,
    KeyNotationFailureTerminalAlias, KeyNotationFailureUnknownKey,
    KeyNotationFailureUppercaseControl, ReservedKeyAction, TerminalKeyAlias,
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
/// key      := one character | f1…f12 | tab | enter | escape | up | down
///           | left | right | home | end | delete | backspace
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
    ];
    // A terminal sends the same byte for these `ctrl-` letters as for the named key.
    const ALIASED: [(char, TerminalKeyAlias); 4] = [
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
                    return Err(KeyNotationFailure::DuplicateModifier(
                        KeyNotationFailureDuplicateModifier {
                            chord: chord.into(),
                            modifier: [KeyModifier::Ctrl, KeyModifier::Alt, KeyModifier::Shift][i],
                        },
                    ));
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
                    .or_else(|| {
                        let n = rest.strip_prefix('f')?.parse().ok()?;
                        (1..=12).contains(&n).then_some(KeyName::F(n))
                    })
                    .ok_or_else(|| {
                        KeyNotationFailure::UnknownKey(KeyNotationFailureUnknownKey {
                            token: rest.into(),
                        })
                    })?,
            };
            if let KeyName::Char(c) = name {
                if c.is_control() {
                    return Err(KeyNotationFailure::ControlCharacter(
                        KeyNotationFailureControlCharacter {
                            character: c.to_string(),
                        },
                    ));
                }
                if shift {
                    return Err(KeyNotationFailure::ShiftedCharacter(
                        KeyNotationFailureShiftedCharacter {
                            chord: chord.into(),
                            character: c.to_string(),
                            control: ctrl,
                            alt,
                        },
                    ));
                }
                if ctrl && c.is_ascii_uppercase() {
                    return Err(KeyNotationFailure::UppercaseControl(
                        KeyNotationFailureUppercaseControl {
                            chord: chord.into(),
                        },
                    ));
                }
                if ctrl && let Some(&(_, alias)) = ALIASED.iter().find(|&&(a, _)| a == c) {
                    return Err(KeyNotationFailure::TerminalAlias(
                        KeyNotationFailureTerminalAlias {
                            chord: chord.into(),
                            alt,
                            alias,
                        },
                    ));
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

    /// `parse_key_notation` reduces every supported notation to
    /// frontend-neutral [`KeyChord`]s — the modifier sets and the named keys
    /// the fzf/zoxide plugins bind, plus the bare-char and function-key forms.
    #[test]
    fn parse_key_notation_yields_neutral_chords() {
        use KeyName::*;
        for (key, name, ctrl, alt, shift) in [
            ("ctrl-r", Char('r'), true, false, false),
            ("alt-c", Char('c'), false, true, false),
            ("tab", Tab, false, false, false),
            ("t", Char('t'), false, false, false),
            ("f5", F(5), false, false, false),
            ("ctrl-alt-x", Char('x'), true, true, false),
            ("alt-ctrl-x", Char('x'), true, true, false),
            ("shift-f5", F(5), false, false, true),
            ("ctrl-left", Left, true, false, false),
            ("alt-enter", Enter, false, true, false),
            ("ctrl--", Char('-'), true, false, false),
        ] {
            assert_eq!(
                parse_key_notation(key),
                Ok(vec![KeyChord {
                    name,
                    ctrl,
                    alt,
                    shift
                }]),
                "{key}"
            );
        }
    }

    /// A notation is chords separated by spaces; runs of spaces are one
    /// separator.
    #[test]
    fn parse_key_notation_splits_sequences() {
        assert_eq!(
            parse_key_notation("ctrl-x  ctrl-e"),
            Ok(vec![ctrl('x'), ctrl('e')])
        );
    }

    /// Each refusal names the offending text, and says what is wanted.
    #[test]
    fn parse_key_notation_refuses_with_the_offending_text() {
        for (key, expected) in [
            ("", KeyNotationFailure::Empty),
            ("   ", KeyNotationFailure::Empty),
            (
                "hyper-x",
                KeyNotationFailure::UnknownKey(KeyNotationFailureUnknownKey {
                    token: "hyper-x".into(),
                }),
            ),
            (
                "f13",
                KeyNotationFailure::UnknownKey(KeyNotationFailureUnknownKey {
                    token: "f13".into(),
                }),
            ),
            (
                "ctrl-",
                KeyNotationFailure::UnknownKey(KeyNotationFailureUnknownKey {
                    token: "ctrl-".into(),
                }),
            ),
            (
                "ctrl-x alt-ctrl-alt-y",
                KeyNotationFailure::DuplicateModifier(KeyNotationFailureDuplicateModifier {
                    chord: "alt-ctrl-alt-y".into(),
                    modifier: KeyModifier::Alt,
                }),
            ),
        ] {
            assert_eq!(parse_key_notation(key).unwrap_err(), expected, "{key:?}");
        }
        for key in ["shift-a", "shift-1", "alt-shift-a", "ctrl-shift-a"] {
            assert!(
                matches!(parse_key_notation(key), Err(KeyNotationFailure::ShiftedCharacter(fact)) if fact.chord == key && fact.character == key.chars().last().unwrap().to_string() && fact.control == key.starts_with("ctrl-") && fact.alt == key.starts_with("alt-"))
            );
        }
        for key in ["ctrl-C", "ctrl-alt-C"] {
            assert_eq!(
                parse_key_notation(key).unwrap_err(),
                KeyNotationFailure::UppercaseControl(KeyNotationFailureUppercaseControl {
                    chord: key.into()
                })
            );
        }
        for (key, alias, alt) in [
            ("ctrl-h", TerminalKeyAlias::Backspace, false),
            ("ctrl-i", TerminalKeyAlias::Tab, false),
            ("ctrl-m", TerminalKeyAlias::Enter, false),
            ("ctrl-[", TerminalKeyAlias::Escape, false),
            ("alt-ctrl-h", TerminalKeyAlias::Backspace, true),
        ] {
            assert_eq!(
                parse_key_notation(key).unwrap_err(),
                KeyNotationFailure::TerminalAlias(KeyNotationFailureTerminalAlias {
                    chord: key.into(),
                    alias,
                    alt
                })
            );
        }
        for (key, character) in [("\u{3}", "\u{3}"), ("ctrl-\u{1b}", "\u{1b}")] {
            assert_eq!(
                parse_key_notation(key).unwrap_err(),
                KeyNotationFailure::ControlCharacter(KeyNotationFailureControlCharacter {
                    character: character.into()
                })
            );
        }
    }
}
