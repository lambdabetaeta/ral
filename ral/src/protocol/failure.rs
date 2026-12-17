//! Failure facts owned by the `ral` host binary.

use ral_core::fact::{
    DraftFailure, DraftOperation, EditorCommandFailure, HostCause, IoCause, RegexCause,
};
use ral_core::path::Kind as EntryKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RalFailure {
    Boot(BootFailure),
    Editor(EditorFailure),
    Plugin(PluginFailure),
    Keybinding(KeybindingFailure),
}

impl HostCause for RalFailure {
    const HOST: &'static str = "ral";

    fn describe(&self) -> String {
        match self {
            Self::Boot(value) => value.describe(),
            Self::Editor(value) => value.describe(),
            Self::Plugin(value) => value.describe(),
            Self::Keybinding(value) => value.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Boot(_) => Vec::new(),
            Self::Editor(value) => value.advice(),
            Self::Plugin(value) => value.advice(),
            Self::Keybinding(value) => value.advice(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BootFailure {
    ProfileNotAbsolute(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorFailure {
    NoPluginContext,
    UnknownStyle {
        style: String,
        offered: Vec<String>,
    },
    Command(EditorCommandFailure),
    Draft {
        operation: DraftOperation,
        cause: DraftFailure,
    },
    Workspace {
        step: EditorWorkspaceStep,
        path: Option<String>,
        cause: EditorWorkspaceFailure,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorWorkspaceStep {
    TemporaryDirectory,
    CreateDirectory,
    CreateBuffer,
    WriteBuffer,
    BufferPath,
    LocateBuffer,
    InspectBuffer,
    OpenBuffer,
    RemoveWorkspace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorWorkspaceFailure {
    Io(IoCause),
    ExpectedRegularFile(Option<EntryKind>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PluginFailure {
    AlreadyLoaded(String),
    RepeatedHook { plugin: String, event: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeybindingFailure {
    Notation {
        key: String,
        cause: KeyNotationFailure,
    },
    ReservedAction {
        key: String,
        action: ReservedKeyAction,
    },
    SequencePrefix(String),
    GuardRegex {
        key: String,
        pattern: String,
        cause: RegexCause,
    },
    UnguardedBuiltinShadow {
        key: String,
        action: BuiltinKeyAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyNotationFailure {
    Empty,
    DuplicateModifier {
        chord: String,
        modifier: KeyModifier,
    },
    UnknownKey(String),
    ControlCharacter(String),
    ShiftedCharacter {
        chord: String,
        character: String,
        control: bool,
        alt: bool,
    },
    UppercaseControl(String),
    TerminalAlias {
        chord: String,
        alt: bool,
        alias: TerminalKeyAlias,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyModifier {
    Ctrl,
    Alt,
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReservedKeyAction {
    Interrupt,
    EndOfFile,
    Newline,
    ExternalEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalKeyAlias {
    Backspace,
    Tab,
    Enter,
    Escape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinKeyAction {
    TextInsertion,
    Completion,
    AcceptLine,
    KeymapEscape,
    HistoryNavigation,
    CursorMovement,
    Deletion,
}

impl BootFailure {
    fn describe(&self) -> String {
        match self {
            Self::ProfileNotAbsolute(path) => {
                format!("the --capabilities profile {path:?} is not absolute")
            }
        }
    }
}

impl EditorFailure {
    fn describe(&self) -> String {
        match self {
            Self::NoPluginContext => "no plugin context (not inside a plugin handler)".into(),
            Self::UnknownStyle { style, offered } => format!(
                "unknown style '{}'; available styles: {}",
                style.escape_debug(),
                offered
                    .iter()
                    .map(|style| format!("'{}'", style.escape_debug()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Command(value) => value.describe(),
            Self::Draft { operation, cause } => {
                let operation = match operation {
                    DraftOperation::Write => "write",
                    DraftOperation::Read => "read",
                };
                format!("{operation} draft: {}", cause.describe())
            }
            Self::Workspace { step, path, cause } => {
                let path = path
                    .as_deref()
                    .map_or_else(String::new, |path| format!(" {path}"));
                format!("could not {}{path}: {}", step.describe(), cause.describe())
            }
        }
    }

    fn advice(&self) -> Vec<String> {
        let mut advice = match self {
            Self::Command(command) => command.advice(),
            Self::Draft { .. } | Self::Workspace { .. } => Vec::new(),
            Self::NoPluginContext | Self::UnknownStyle { .. } => return Vec::new(),
        };
        advice.push("the input buffer was not changed".into());
        advice
    }
}

impl EditorWorkspaceStep {
    fn describe(self) -> &'static str {
        match self {
            Self::TemporaryDirectory => "find a temporary directory",
            Self::CreateDirectory => "create the editor workspace",
            Self::CreateBuffer => "create the draft file",
            Self::WriteBuffer => "write the draft file",
            Self::BufferPath => "get the draft file path",
            Self::LocateBuffer => "locate the draft file",
            Self::InspectBuffer => "inspect the draft file",
            Self::OpenBuffer => "open the draft file",
            Self::RemoveWorkspace => "remove the editor workspace",
        }
    }
}

impl EditorWorkspaceFailure {
    fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.describe(),
            Self::ExpectedRegularFile(found) => {
                let found = match found {
                    None => return "the draft file is missing".into(),
                    Some(EntryKind::File) => "a regular file",
                    Some(EntryKind::Dir) => "a directory",
                    Some(EntryKind::Symlink) => "a symlink",
                    Some(EntryKind::Other) => "another kind of non-regular file",
                };
                format!("expected a regular draft file, got {found}")
            }
        }
    }
}

impl PluginFailure {
    fn describe(&self) -> String {
        match self {
            Self::AlreadyLoaded(name) => {
                format!("plugin '{}' is already loaded", name.escape_debug())
            }
            Self::RepeatedHook { plugin, event } => {
                format!("plugin '{}' handles `{event}` twice", plugin.escape_debug())
            }
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::RepeatedHook { .. } => {
                vec!["a manifest lists each event once; one handler can do both jobs".into()]
            }
            Self::AlreadyLoaded(_) => Vec::new(),
        }
    }
}

impl KeybindingFailure {
    fn describe(&self) -> String {
        match self {
            Self::Notation { key, cause } => {
                format!("keybinding '{}': {}", key.escape_debug(), cause.describe())
            }
            Self::ReservedAction { key, action } => format!(
                "keybinding '{}' is reserved for {} and cannot be bound by a plugin",
                key.escape_debug(),
                action.describe()
            ),
            Self::SequencePrefix(key) => format!(
                "keybinding '{}' does not begin with plain ctrl-x",
                key.escape_debug()
            ),
            Self::GuardRegex {
                key,
                pattern,
                cause,
            } => format!(
                "keybinding '{}': invalid guard regex {pattern:?}: {}",
                key.escape_debug(),
                cause.describe()
            ),
            Self::UnguardedBuiltinShadow { key, action } => format!(
                "keybinding '{}', guarded `always, would shadow the built-in {} on every press",
                key.escape_debug(),
                action.describe()
            ),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Notation { cause, .. } => cause.advice(),
            Self::SequencePrefix(_) => vec![
                "a key sequence begins with ctrl-x, the prefix the line editor leaves free for sequences".into(),
            ],
            Self::UnguardedBuiltinShadow { .. } => vec![
                "guard it with `when '<regex>' so presses where the regex does not match fall through".into(),
            ],
            Self::ReservedAction { .. } | Self::GuardRegex { .. } => Vec::new(),
        }
    }
}

impl KeyNotationFailure {
    fn describe(&self) -> String {
        match self {
            Self::Empty => "the key notation is empty".into(),
            Self::DuplicateModifier { chord, modifier } => format!(
                "modifier '{}' appears twice in '{}'",
                modifier.describe(),
                chord.escape_debug()
            ),
            Self::UnknownKey(token) => format!("'{}' is not a key", token.escape_debug()),
            Self::ControlCharacter(character) => {
                format!("'{}' is a control character", character.escape_debug())
            }
            Self::ShiftedCharacter { chord, .. } => format!(
                "'{}' shifts a character, and the shifted character is itself the key",
                chord.escape_debug()
            ),
            Self::UppercaseControl(chord) => format!(
                "'{}' is the same key to a terminal as its lowercase form",
                chord.escape_debug()
            ),
            Self::TerminalAlias { chord, alias, .. } => format!(
                "'{}' is {} to a terminal",
                chord.escape_debug(),
                alias.describe()
            ),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Empty => vec!["name a key such as 'ctrl-r'".into()],
            Self::DuplicateModifier { .. } => Vec::new(),
            Self::UnknownKey(_) => vec![
                "a key is one character, f1 to f12, or one of tab, enter, escape, up, down, left, right, home, end, delete, backspace".into(),
            ],
            Self::ControlCharacter(_) => {
                vec!["name the key that sends it, e.g. 'ctrl-c' or 'escape'".into()]
            }
            Self::ShiftedCharacter {
                character,
                control,
                alt,
                ..
            } => {
                let mut chars = character.chars();
                let Some(character) = chars.next().filter(|c| c.is_alphabetic()) else {
                    return Vec::new();
                };
                if chars.next().is_some() {
                    return Vec::new();
                }
                let converted = if *control {
                    character.to_lowercase().collect::<String>()
                } else {
                    character.to_uppercase().collect()
                };
                let mut chars = converted.chars();
                match (chars.next(), chars.next()) {
                    (Some(character), None) => {
                        let key = control_key_suggestion(character, *control, *alt);
                        vec![format!("did you mean '{key}'?")]
                    }
                    _ => Vec::new(),
                }
            }
            Self::UppercaseControl(chord) => {
                let mut rest = chord.as_str();
                let (mut control, mut alt) = (false, false);
                while let Some(tail) = rest
                    .strip_prefix("ctrl-")
                    .or_else(|| rest.strip_prefix("alt-"))
                {
                    control |= rest.starts_with("ctrl-");
                    alt |= rest.starts_with("alt-");
                    rest = tail;
                }
                let mut chars = rest.chars();
                match (chars.next(), chars.next()) {
                    (Some(character), None) if control && character.is_ascii_uppercase() => {
                        let key =
                            control_key_suggestion(character.to_ascii_lowercase(), true, alt);
                        vec![format!("did you mean '{key}'?")]
                    }
                    _ => Vec::new(),
                }
            }
            Self::TerminalAlias { alt, alias, .. } => vec![format!(
                "did you mean '{}{}'?",
                if *alt { "alt-" } else { "" },
                alias.describe()
            )],
        }
    }
}

fn control_key_suggestion(character: char, control: bool, alt: bool) -> String {
    let alias = if control {
        match character {
            'h' => Some("backspace"),
            'i' => Some("tab"),
            'm' => Some("enter"),
            '[' => Some("escape"),
            _ => None,
        }
    } else {
        None
    };
    format!(
        "{}{}{}",
        if control && alias.is_none() {
            "ctrl-"
        } else {
            ""
        },
        if alt { "alt-" } else { "" },
        alias.map_or_else(|| character.to_string(), str::to_owned)
    )
}

impl KeyModifier {
    fn describe(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Shift => "shift",
        }
    }
}

impl ReservedKeyAction {
    fn describe(self) -> &'static str {
        match self {
            Self::Interrupt => "interrupt",
            Self::EndOfFile => "end of file",
            Self::Newline => "newline",
            Self::ExternalEditor => "external editor",
        }
    }
}

impl TerminalKeyAlias {
    fn describe(self) -> &'static str {
        match self {
            Self::Backspace => "backspace",
            Self::Tab => "tab",
            Self::Enter => "enter",
            Self::Escape => "escape",
        }
    }
}

impl BuiltinKeyAction {
    fn describe(self) -> &'static str {
        match self {
            Self::TextInsertion => "text insertion",
            Self::Completion => "completion",
            Self::AcceptLine => "accept line",
            Self::KeymapEscape => "keymap escape",
            Self::HistoryNavigation => "history navigation",
            Self::CursorMovement => "cursor movement",
            Self::Deletion => "deletion",
        }
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    use ral_core::data::FOValue;
    use ral_core::data::datum::{Datum, tag};
    use ral_core::error::Error;
    use ral_core::fact::{Denial, EditorCommandCause, EditorVariable, Failure, Reason};

    #[test]
    fn editor_buffer_advice_does_not_leak_to_process_or_authority_refusals() {
        let denied = Denial::decode(&tag(
            "exec-run",
            Some(FOValue::Map {
                entries: vec![
                    (
                        "cause".into(),
                        tag("missing-allowance", Some(tag("single", None))),
                    ),
                    ("requested".into(), String::from("editor").encode()),
                ]
                .into(),
            }),
        ))
        .unwrap();
        for reason in [
            Reason::process("editor", Failure::NotFound),
            Reason::Denied(Box::new(denied)),
        ] {
            let decoded = Reason::decode(&reason.clone().encode()).unwrap();
            assert_eq!(decoded, reason);
            assert!(
                decoded
                    .advice()
                    .iter()
                    .all(|advice| !advice.contains("input buffer"))
            );
            assert!(!Error::new(decoded).plain().contains("input buffer"));
        }
    }

    #[test]
    fn ral_failures_round_trip_host_words_and_advice() {
        let command = Reason::host(&RalFailure::Editor(EditorFailure::Command(
            EditorCommandFailure {
                variable: EditorVariable::Visual,
                cause: EditorCommandCause::Nul,
            },
        )));
        let decoded = Reason::decode(&command.clone().encode()).unwrap();
        assert_eq!(decoded, command);
        assert!(decoded.describe().starts_with("ral: VISUAL"));
        assert!(
            decoded
                .advice()
                .iter()
                .any(|advice| advice == "the input buffer was not changed")
        );

        let no_ctx = Reason::host(&RalFailure::Editor(EditorFailure::NoPluginContext));
        assert_eq!(
            no_ctx.describe(),
            "ral: no plugin context (not inside a plugin handler)"
        );
        assert_eq!(no_ctx.advice(), Vec::<String>::new());
    }
}
