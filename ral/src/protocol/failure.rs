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
    ProfileNotAbsolute(BootFailureProfileNotAbsolute),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BootFailureProfileNotAbsolute {
    pub(crate) path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorFailure {
    NoPluginContext,
    UnknownStyle(EditorFailureUnknownStyle),
    Command(EditorCommandFailure),
    Draft(EditorFailureDraft),
    Workspace(EditorFailureWorkspace),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorFailureUnknownStyle {
    pub(crate) style: String,
    pub(crate) offered: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorFailureDraft {
    pub(crate) operation: DraftOperation,
    pub(crate) cause: DraftFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorFailureWorkspace {
    pub(crate) step: EditorWorkspaceStep,
    pub(crate) path: Option<String>,
    pub(crate) cause: EditorWorkspaceFailure,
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
    ExpectedRegularFile(EditorWorkspaceFailureExpectedRegularFile),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorWorkspaceFailureExpectedRegularFile {
    pub(crate) found: Option<EntryKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PluginFailure {
    AlreadyLoaded(PluginFailureAlreadyLoaded),
    RepeatedHook(PluginFailureRepeatedHook),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginFailureAlreadyLoaded {
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginFailureRepeatedHook {
    pub(crate) plugin: String,
    pub(crate) event: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeybindingFailure {
    Notation(KeybindingFailureNotation),
    ReservedAction(KeybindingFailureReservedAction),
    SequencePrefix(KeybindingFailureSequencePrefix),
    GuardRegex(KeybindingFailureGuardRegex),
    UnguardedBuiltinShadow(KeybindingFailureUnguardedBuiltinShadow),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeybindingFailureNotation {
    pub(crate) key: String,
    pub(crate) cause: KeyNotationFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeybindingFailureReservedAction {
    pub(crate) key: String,
    pub(crate) action: ReservedKeyAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeybindingFailureSequencePrefix {
    pub(crate) key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeybindingFailureGuardRegex {
    pub(crate) key: String,
    pub(crate) pattern: String,
    pub(crate) cause: RegexCause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeybindingFailureUnguardedBuiltinShadow {
    pub(crate) key: String,
    pub(crate) action: BuiltinKeyAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyNotationFailure {
    Empty,
    DuplicateModifier(KeyNotationFailureDuplicateModifier),
    UnknownKey(KeyNotationFailureUnknownKey),
    ControlCharacter(KeyNotationFailureControlCharacter),
    ShiftedCharacter(KeyNotationFailureShiftedCharacter),
    UppercaseControl(KeyNotationFailureUppercaseControl),
    TerminalAlias(KeyNotationFailureTerminalAlias),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureDuplicateModifier {
    pub(crate) chord: String,
    pub(crate) modifier: KeyModifier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureUnknownKey {
    pub(crate) token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureControlCharacter {
    pub(crate) character: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureShiftedCharacter {
    pub(crate) chord: String,
    pub(crate) character: String,
    pub(crate) control: bool,
    pub(crate) alt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureUppercaseControl {
    pub(crate) chord: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyNotationFailureTerminalAlias {
    pub(crate) chord: String,
    pub(crate) alt: bool,
    pub(crate) alias: TerminalKeyAlias,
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
            Self::ProfileNotAbsolute(value) => value.describe(),
        }
    }
}

impl BootFailureProfileNotAbsolute {
    fn describe(&self) -> String {
        format!("the --capabilities profile {:?} is not absolute", self.path)
    }
}

impl EditorFailure {
    fn describe(&self) -> String {
        match self {
            Self::NoPluginContext => "no plugin context (not inside a plugin handler)".into(),
            Self::UnknownStyle(value) => value.describe(),
            Self::Command(value) => value.describe(),
            Self::Draft(value) => value.describe(),
            Self::Workspace(value) => value.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        let mut advice = match self {
            Self::Command(command) => command.advice(),
            Self::Draft(_) | Self::Workspace(_) => Vec::new(),
            Self::NoPluginContext | Self::UnknownStyle(_) => return Vec::new(),
        };
        advice.push("the input buffer was not changed".into());
        advice
    }
}

impl EditorFailureUnknownStyle {
    fn describe(&self) -> String {
        format!(
            "unknown style '{}'; available styles: {}",
            self.style.escape_debug(),
            self.offered
                .iter()
                .map(|style| format!("'{}'", style.escape_debug()))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

impl EditorFailureDraft {
    fn describe(&self) -> String {
        let operation = match self.operation {
            DraftOperation::Write => "write",
            DraftOperation::Read => "read",
        };
        format!("{operation} draft: {}", self.cause.describe())
    }
}

impl EditorFailureWorkspace {
    fn describe(&self) -> String {
        let path = self
            .path
            .as_deref()
            .map_or_else(String::new, |path| format!(" {path}"));
        format!(
            "could not {}{path}: {}",
            self.step.describe(),
            self.cause.describe()
        )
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
            Self::ExpectedRegularFile(value) => value.describe(),
        }
    }
}

impl EditorWorkspaceFailureExpectedRegularFile {
    fn describe(&self) -> String {
        let found = match self.found {
            None => return "the draft file is missing".into(),
            Some(EntryKind::File) => "a regular file",
            Some(EntryKind::Dir) => "a directory",
            Some(EntryKind::Symlink) => "a symlink",
            Some(EntryKind::Other) => "another kind of non-regular file",
        };
        format!("expected a regular draft file, got {found}")
    }
}

impl PluginFailure {
    fn describe(&self) -> String {
        match self {
            Self::AlreadyLoaded(value) => value.describe(),
            Self::RepeatedHook(value) => value.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::RepeatedHook(_) => {
                vec!["a manifest lists each event once; one handler can do both jobs".into()]
            }
            Self::AlreadyLoaded(_) => Vec::new(),
        }
    }
}

impl PluginFailureAlreadyLoaded {
    fn describe(&self) -> String {
        format!("plugin '{}' is already loaded", self.name.escape_debug())
    }
}

impl PluginFailureRepeatedHook {
    fn describe(&self) -> String {
        format!(
            "plugin '{}' handles `{}` twice",
            self.plugin.escape_debug(),
            self.event
        )
    }
}

impl KeybindingFailure {
    fn describe(&self) -> String {
        match self {
            Self::Notation(value) => value.describe(),
            Self::ReservedAction(value) => value.describe(),
            Self::SequencePrefix(value) => value.describe(),
            Self::GuardRegex(value) => value.describe(),
            Self::UnguardedBuiltinShadow(value) => value.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Notation(value) => value.cause.advice(),
            Self::SequencePrefix(_) => vec![
                "a key sequence begins with ctrl-x, the prefix the line editor leaves free for sequences".into(),
            ],
            Self::UnguardedBuiltinShadow(_) => vec![
                "guard it with `when '<regex>' so presses where the regex does not match fall through".into(),
            ],
            Self::ReservedAction(_) | Self::GuardRegex(_) => Vec::new(),
        }
    }
}

impl KeybindingFailureNotation {
    fn describe(&self) -> String {
        format!(
            "keybinding '{}': {}",
            self.key.escape_debug(),
            self.cause.describe()
        )
    }
}

impl KeybindingFailureReservedAction {
    fn describe(&self) -> String {
        format!(
            "keybinding '{}' is reserved for {} and cannot be bound by a plugin",
            self.key.escape_debug(),
            self.action.describe()
        )
    }
}

impl KeybindingFailureSequencePrefix {
    fn describe(&self) -> String {
        format!(
            "keybinding '{}' does not begin with plain ctrl-x",
            self.key.escape_debug()
        )
    }
}

impl KeybindingFailureGuardRegex {
    fn describe(&self) -> String {
        format!(
            "keybinding '{}': invalid guard regex {:?}: {}",
            self.key.escape_debug(),
            self.pattern,
            self.cause.describe()
        )
    }
}

impl KeybindingFailureUnguardedBuiltinShadow {
    fn describe(&self) -> String {
        format!(
            "keybinding '{}', guarded `always, would shadow the built-in {} on every press",
            self.key.escape_debug(),
            self.action.describe()
        )
    }
}

impl KeyNotationFailure {
    fn describe(&self) -> String {
        match self {
            Self::Empty => "the key notation is empty".into(),
            Self::DuplicateModifier(value) => value.describe(),
            Self::UnknownKey(value) => value.describe(),
            Self::ControlCharacter(value) => value.describe(),
            Self::ShiftedCharacter(value) => value.describe(),
            Self::UppercaseControl(value) => value.describe(),
            Self::TerminalAlias(value) => value.describe(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Empty => vec!["name a key such as 'ctrl-r'".into()],
            Self::DuplicateModifier(_) => Vec::new(),
            Self::UnknownKey(_) => vec![
                "a key is one character, f1 to f12, or one of tab, enter, escape, up, down, left, right, home, end, delete, backspace".into(),
            ],
            Self::ControlCharacter(_) => {
                vec!["name the key that sends it, e.g. 'ctrl-c' or 'escape'".into()]
            }
            Self::ShiftedCharacter(value) => {
                let mut chars = value.character.chars();
                let Some(character) = chars.next().filter(|c| c.is_alphabetic()) else {
                    return Vec::new();
                };
                if chars.next().is_some() {
                    return Vec::new();
                }
                let converted = if value.control {
                    character.to_lowercase().collect::<String>()
                } else {
                    character.to_uppercase().collect()
                };
                let mut chars = converted.chars();
                match (chars.next(), chars.next()) {
                    (Some(character), None) => {
                        let key = control_key_suggestion(character, value.control, value.alt);
                        vec![format!("did you mean '{key}'?")]
                    }
                    _ => Vec::new(),
                }
            }
            Self::UppercaseControl(value) => {
                let mut rest = value.chord.as_str();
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
            Self::TerminalAlias(value) => vec![format!(
                "did you mean '{}{}'?",
                if value.alt { "alt-" } else { "" },
                value.alias.describe()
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

impl KeyNotationFailureDuplicateModifier {
    fn describe(&self) -> String {
        format!(
            "modifier '{}' appears twice in '{}'",
            self.modifier.describe(),
            self.chord.escape_debug()
        )
    }
}

impl KeyNotationFailureUnknownKey {
    fn describe(&self) -> String {
        format!("'{}' is not a key", self.token.escape_debug())
    }
}

impl KeyNotationFailureControlCharacter {
    fn describe(&self) -> String {
        format!("'{}' is a control character", self.character.escape_debug())
    }
}

impl KeyNotationFailureShiftedCharacter {
    fn describe(&self) -> String {
        format!(
            "'{}' shifts a character, and the shifted character is itself the key",
            self.chord.escape_debug()
        )
    }
}

impl KeyNotationFailureUppercaseControl {
    fn describe(&self) -> String {
        format!(
            "'{}' is the same key to a terminal as its lowercase form",
            self.chord.escape_debug()
        )
    }
}

impl KeyNotationFailureTerminalAlias {
    fn describe(&self) -> String {
        format!(
            "'{}' is {} to a terminal",
            self.chord.escape_debug(),
            self.alias.describe()
        )
    }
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
