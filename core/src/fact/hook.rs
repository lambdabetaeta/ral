//! The hook events a plugin manifest names, what each passes its handler and
//! what the handler returns, and a keybinding's guard.

use crate::data::FOValue;
use crate::data::datum::{Datum, UnsignedInt, exact_keys, field, record_map};
use crate::fact::DecodeFailure;
use crate::ty::{Ty, Typed, closed_record};
use crate::{label, record, variant};
use strum::{EnumString, IntoStaticStr, VariantArray};

/// A hook event's argument and result types.
pub trait HookPayload: Typed {
    const EVENT: HookEvent;
    /// What the event's handler returns.
    type Result: Typed;
}

/// Hook variants, argument types, result types, and manifest labels.
macro_rules! hook_events {
    ($then:ident) => {
        $then! {
            BufferChange($crate::fact::BufferChange) -> (): "buffer-change",
            Complete($crate::fact::CommandAt)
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
            const EVENT: HookEvent = HookEvent::$event;
            type Result = $result;
        })+
    };
}

hook_events!(hook_event_enum);
label!(HookEvent);

#[derive(Clone, Debug)]
pub struct BufferChange {
    pub old: String,
}

record!(typed BufferChange { old: "old" });

/// `words[current]` spans source characters `offset..end`, including any written
/// quote fences. `prefix` is its lexer-derived text up to the cursor. Empty
/// `words` means the buffer did not lex.
#[derive(Clone, Debug, Default)]
pub struct CommandAt {
    pub words: Vec<String>,
    pub current: usize,
    pub offset: usize,
    pub prefix: String,
    pub end: usize,
}

impl Datum for CommandAt {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("words".into(), self.words.encode()),
            ("current".into(), UnsignedInt(self.current).encode()),
            ("offset".into(), UnsignedInt(self.offset).encode()),
            ("prefix".into(), self.prefix.encode()),
            ("end".into(), UnsignedInt(self.end).encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["words", "current", "offset", "prefix", "end"])?;
        Ok(Self {
            words: field(v, "words")?,
            current: field::<UnsignedInt<usize>>(v, "current")?.0,
            offset: field::<UnsignedInt<usize>>(v, "offset")?.0,
            prefix: field(v, "prefix")?,
            end: field::<UnsignedInt<usize>>(v, "end")?.0,
        })
    }
}

impl Typed for CommandAt {
    fn ty() -> Ty {
        crate::memoized_ty!(closed_record(&[
            ("words", Vec::<String>::ty()),
            ("current", UnsignedInt::<usize>::ty()),
            ("offset", UnsignedInt::<usize>::ty()),
            ("prefix", String::ty()),
            ("end", UnsignedInt::<usize>::ty()),
        ]))
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_offsets_are_written_ints() {
        let at = CommandAt {
            words: vec!["ls".into(), "dir".into()],
            current: 1,
            offset: 3,
            prefix: "di".into(),
            end: 6,
        };
        let record = at.clone().encode();
        assert_eq!(record.field("words"), Some(&at.words.clone().encode()));
        assert_eq!(record.field("current"), Some(&1_i64.encode()));
        assert_eq!(record.field("offset"), Some(&3_i64.encode()));
        assert_eq!(record.field("prefix"), Some(&"di".to_owned().encode()));
        assert_eq!(record.field("end"), Some(&6_i64.encode()));
        let decoded = CommandAt::decode(&record).unwrap();
        assert_eq!(decoded.words, at.words);
        assert_eq!(decoded.current, at.current);
        assert_eq!(decoded.offset, at.offset);
        assert_eq!(decoded.prefix, at.prefix);
        assert_eq!(decoded.end, at.end);

        let old_record = record_map(vec![
            ("words".into(), at.words.encode()),
            ("current".into(), 1_i64.encode()),
            ("offset".into(), 3_i64.encode()),
        ]);
        assert!(CommandAt::decode(&old_record).is_err());
    }
}
