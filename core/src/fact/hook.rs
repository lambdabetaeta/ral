//! What plugins add to a session: hook events and key bindings, with the payload
//! each hands its handler and what the handler returns.

use crate::data::datum::{Datum, UnsignedInt};
use crate::ty::Typed;
use strum::{EnumString, IntoStaticStr, VariantArray};

/// A hook handler receives this payload and returns `Result`.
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
            Datum, Typed,
        )]
        pub enum HookEvent {
            $(#[strum(serialize = $label)] #[datum($label)] $event),+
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

/// The line under edit, split at the cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum, Typed)]
pub struct Line {
    pub left: String,
    pub right: String,
}

/// The line editor's keymap, as the rc's `edit-mode:` sets it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Datum, Typed)]
pub enum Keymap {
    #[default]
    Emacs,
    Vi,
}

/// How the line editor takes a key; `Insert` throughout emacs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum, Typed)]
pub enum InputMode {
    Insert,
    Command,
    Replace,
}

#[derive(Clone, Debug, Datum, Typed)]
pub struct BufferChange {
    pub line: Line,
    pub old: Line,
    pub keymap: Keymap,
}

/// A `buffer-change` hook draws marks on the line. The last ghost or overlapping paint wins.
#[derive(Clone, Debug, PartialEq, Eq, Datum, Typed)]
pub enum Mark {
    Ghost(String),
    Paint(Paint),
}

/// The characters `start..end` of the line, clamped to it, in a style.
#[derive(Clone, Debug, PartialEq, Eq, Datum, Typed)]
pub struct Paint {
    pub start: i64,
    pub end: i64,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum, Typed)]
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
    #[datum("bracket-1")]
    Bracket1,
    #[datum("bracket-2")]
    Bracket2,
    #[datum("bracket-3")]
    Bracket3,
}

/// The simple command around the cursor.
///
/// `word` is `words[current]` as written, quote fences included, split at the
/// cursor; `before` is the source up to it, and `prefix` its lexer-derived text
/// up to the cursor.  Empty `words` means the line did not lex.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum, Typed)]
pub struct CommandAt {
    pub words: Vec<String>,
    pub current: UnsignedInt<usize>,
    pub prefix: String,
    pub before: String,
    pub word: Line,
}

#[derive(Clone, Debug, Datum, Typed)]
pub struct Completion {
    pub line: Line,
    pub at: CommandAt,
    pub keymap: Keymap,
}

/// A path candidate's `replacement` is source-quoted; a directory's `display` ends in `/`.
#[derive(Clone, Debug, PartialEq, Eq, Datum, Typed)]
pub struct Candidate {
    pub replacement: String,
    pub display: String,
}

#[derive(Clone, Debug, Datum, Typed)]
pub struct PreExec {
    pub src: String,
}

#[derive(Clone, Debug, Datum, Typed)]
pub struct PostExec {
    pub src: String,
    pub status: i64,
}

#[derive(Clone, Debug, Datum, Typed)]
pub struct Chpwd {
    pub old: String,
    pub new: String,
}

/// `mode` is the editor's at the press.
#[derive(Clone, Debug, Datum, Typed)]
pub struct KeyPress {
    pub line: Line,
    pub key: String,
    pub mode: InputMode,
    pub keymap: Keymap,
}

/// One thing the session does after a key press, in the order returned.
#[derive(Clone, Debug, PartialEq, Eq, Datum, Typed)]
pub enum Next {
    Run(String),
    Edit(Line),
    #[datum("say")]
    Print(String),
}

impl HookPayload for KeyPress {
    type Result = Vec<Next>;
}

/// A key binding applies unconditionally or when the regex matches left of the cursor.
#[derive(Clone, Debug, PartialEq, Eq, Datum, Typed)]
pub enum Guard {
    Always,
    When(String),
}
