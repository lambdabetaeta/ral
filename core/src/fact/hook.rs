//! What a plugin adds to a session: the hook events, its keybindings, what
//! each passes its handler and what the handler returns.

use crate::data::datum::UnsignedInt;
use crate::ty::Typed;
use crate::{label, record, variant};
use strum::{EnumString, IntoStaticStr, VariantArray};

/// What a handler is passed, and what it returns.
pub trait HookPayload: Typed {
    type Result: Typed;
}

/// The payload of a hook event.
pub trait EventPayload: HookPayload {
    const EVENT: HookEvent;
}

/// Hook variants, argument types, result types, and manifest labels.
macro_rules! hook_events {
    ($then:ident) => {
        $then! {
            BufferChange($crate::fact::BufferChange)
                -> ::std::vec::Vec<$crate::fact::Mark>: "buffer-change",
            Complete($crate::fact::Completion)
                -> ::std::vec::Vec<$crate::fact::Candidate>: "complete",
            PreExec($crate::fact::PreExec) -> ::std::string::String: "pre-exec",
            PostExec($crate::fact::PostExec) -> (): "post-exec",
            Chpwd($crate::fact::Chpwd) -> (): "chpwd",
            Prompt(::std::string::String) -> ::std::string::String: "prompt",
        }
    };
}
pub(crate) use hook_events;

macro_rules! hook_event_enum {
    ($($event:ident($payload:ty) -> $result:ty: $label:literal),+ $(,)?) => {
        /// Hook events recognised in manifests.
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, Hash, EnumString, IntoStaticStr, VariantArray,
        )]
        pub enum HookEvent {
            $(#[strum(serialize = $label)] $event),+
        }

        $(impl HookPayload for $payload {
            type Result = $result;
        }
        impl EventPayload for $payload {
            const EVENT: HookEvent = HookEvent::$event;
        })+
    };
}

hook_events!(hook_event_enum);
label!(typed HookEvent);

/// The line under edit, split at the cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub left: String,
    pub right: String,
}

record!(typed Line {
    left: "left",
    right: "right",
});

/// The line editor's keymap, as the rc's `edit-mode:` sets it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Keymap {
    #[default]
    Emacs,
    Vi,
}

label!(typed Keymap);

/// How the line editor takes a key; `Insert` throughout emacs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum InputMode {
    Insert,
    Command,
    Replace,
}

label!(typed InputMode);

#[derive(Clone, Debug)]
pub struct BufferChange {
    pub line: Line,
    pub old: Line,
    pub keymap: Keymap,
}

record!(typed BufferChange {
    line: "line",
    old: "old",
    keymap: "keymap",
});

/// What a `buffer-change` hook draws on the line; the last ghost shows, and a
/// later paint covers an earlier one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Ghost(String),
    Paint(Paint),
}

variant!(typed Mark {
    Ghost(String): "ghost",
    Paint(Paint): "paint",
});

/// The characters `start..end` of the line, clamped to it, in a style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paint {
    pub start: i64,
    pub end: i64,
    pub style: Style,
}

record!(typed Paint {
    start: "start",
    end: "end",
    style: "style",
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Style {
    Command,
    Builtin,
    Prelude,
    Argument,
    Option,
    PathExists,
    PathMissing,
    String,
    Number,
    Comment,
    Error,
    Match,
    #[strum(serialize = "bracket-1")]
    Bracket1,
    #[strum(serialize = "bracket-2")]
    Bracket2,
    #[strum(serialize = "bracket-3")]
    Bracket3,
}

label!(typed Style);

/// The simple command around the cursor.
///
/// `word` is `words[current]` as written, quote fences included, split at the
/// cursor; `before` is the source up to it, and `prefix` its lexer-derived text
/// up to the cursor.  Empty `words` means the line did not lex.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandAt {
    pub words: Vec<String>,
    pub current: UnsignedInt<usize>,
    pub prefix: String,
    pub before: String,
    pub word: Line,
}

record!(typed CommandAt {
    words: "words",
    current: "current",
    prefix: "prefix",
    before: "before",
    word: "word",
});

#[derive(Clone, Debug)]
pub struct Completion {
    pub line: Line,
    pub at: CommandAt,
    pub keymap: Keymap,
}

record!(typed Completion {
    line: "line",
    at: "at",
    keymap: "keymap",
});

/// A path candidate's `replacement` is source-quoted; a directory's `display` ends in `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub replacement: String,
    pub display: String,
}

record!(typed Candidate {
    replacement: "replacement",
    display: "display",
});

#[derive(Clone, Debug)]
pub struct PreExec {
    pub src: String,
}

record!(typed PreExec { src: "src" });

#[derive(Clone, Debug)]
pub struct PostExec {
    pub src: String,
    pub status: i64,
}

record!(typed PostExec {
    src: "src",
    status: "status",
});

#[derive(Clone, Debug)]
pub struct Chpwd {
    pub old: String,
    pub new: String,
}

record!(typed Chpwd {
    old: "old",
    new: "new",
});

/// `mode` is the editor's at the press.
#[derive(Clone, Debug)]
pub struct KeyPress {
    pub line: Line,
    pub key: String,
    pub mode: InputMode,
    pub keymap: Keymap,
}

record!(typed KeyPress {
    line: "line",
    key: "key",
    mode: "mode",
    keymap: "keymap",
});

/// One thing the session does after a key press, in the order returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Run(String),
    Edit(Line),
    Say(String),
}

variant!(typed Next {
    Run(String): "run",
    Edit(Line): "edit",
    Say(String): "say",
});

impl HookPayload for KeyPress {
    type Result = Vec<Next>;
}

/// Where a binding claims its key: always, or only where the regex matches
/// left of the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Guard {
    Always,
    When(String),
}

variant!(typed Guard {
    Always: "always",
    When(String): "when",
});
