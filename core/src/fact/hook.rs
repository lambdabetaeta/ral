//! The hook events a plugin manifest names, what each passes its handler and
//! what the handler returns, and a keybinding's guard.

use crate::ty::Typed;
use crate::{label, record, variant};
use strum::{EnumString, IntoStaticStr, VariantArray};

/// What a hook event passes its handler; the payload fixes the event, so a
/// dispatcher cannot pass one event's payload to another's handlers.
pub trait HookPayload: Typed {
    const EVENT: HookEvent;
    /// What the event's handler returns.
    type Result: Typed;
}

/// Every hook event, a row each: its variant, its payload, its handler's
/// result, its manifest label.  `$then` receives the rows, so `HookEvent` here
/// and the checker's hook-event vocabulary are one list.  Payloads are
/// distinct, as each is its event's [`HookPayload`], and fully qualified, so
/// every invocation site names the same types.
macro_rules! hook_events {
    ($then:ident) => {
        $then! {
            BufferChange($crate::fact::BufferChange) -> (): "buffer-change",
            Complete($crate::fact::CommandAt)
                -> ::std::vec::Vec<$crate::fact::Candidate>: "complete",
            PreExec($crate::fact::PreExec) -> ::std::string::String: "pre-exec",
            PostExec($crate::fact::PostExec) -> (): "post-exec",
            Chpwd($crate::fact::Chpwd) -> (): "chpwd",
            // `String` is the prompt's by this row alone: no other event may take it.
            Prompt(::std::string::String) -> ::std::string::String: "prompt",
        }
    };
}
pub(crate) use hook_events;

macro_rules! hook_event_enum {
    ($($event:ident($payload:ty) -> $result:ty: $label:literal),+ $(,)?) => {
        /// Hook events recognised in manifests.  A typo is a static error, so a
        /// plugin cannot register a handler that never fires.
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, Hash, EnumString, IntoStaticStr, VariantArray,
        )]
        pub enum HookEvent {
            $(#[strum(serialize = $label)] $event),+
        }

        $(impl HookPayload for $payload {
            const EVENT: HookEvent = HookEvent::$event;
            type Result = $result;
        })+
    };
}

hook_events!(hook_event_enum);
label!(HookEvent);

// What each hook event passes its handler.

#[derive(Clone, Debug)]
pub struct BufferChange {
    pub old: String,
}

record!(typed BufferChange { old: "old" });

/// The simple command around the cursor: `words[current]` is the word
/// being typed, starting at char `offset`; the default, no command.
#[derive(Clone, Debug, Default)]
pub struct CommandAt {
    pub words: Vec<String>,
    pub current: usize,
    pub offset: usize,
}

record!(typed CommandAt {
    words: "words",
    current: "current",
    offset: "offset",
});

/// One completion candidate, as a `complete` handler returns them.
///
/// `replacement` is substituted into the buffer when chosen, and `display` is
/// shown in a menu.  A path candidate's `replacement` is already
/// source-quoted; a directory's `display` ends in `/`.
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

#[derive(Clone, Debug)]
pub struct KeyPress {
    pub key: String,
    pub mode: String,
}

record!(typed KeyPress {
    key: "key",
    mode: "mode",
});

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
