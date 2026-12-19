//! External argv validation and remediation by [`Head`]. The checker
//! classifies known type heads; pre-spawn validation classifies actual value
//! heads. A handler uses the argv policy of its command name, including the
//! wider policy for argv builtins, which accept renderable non-`Unit` values.

use super::Head;
use strum::{IntoStaticStr, VariantArray};

/// A shape the exec boundary refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RefusedArg {
    /// `Unit`.
    Unit,
    /// A list.
    List,
    /// A map or record.
    Map,
    /// A block, a lambda, or a native — a computation that has not run.
    Block,
    /// A concurrent block, possibly still running.
    Handle,
    /// Bytes are a channel, not a word.
    Bytes,
}

impl RefusedArg {
    /// The external argv refusal for a type or value head, if any.
    pub(crate) fn of_head(head: Head) -> Option<Self> {
        match head {
            Head::Unit => Some(Self::Unit),
            Head::List => Some(Self::List),
            // A record is a map at run time, and is refused as the map it is.
            Head::Map | Head::Record => Some(Self::Map),
            Head::Thunk => Some(Self::Block),
            Head::Handle => Some(Self::Handle),
            Head::Bytes => Some(Self::Bytes),
            Head::Bool | Head::Int | Head::Float | Head::String | Head::Variant => None,
        }
    }

    /// The refusal for an argument `shown` as its type and passed to `cmd`.
    pub(crate) fn headline(cmd: &str, shown: impl std::fmt::Display) -> String {
        format!("cannot pass {shown} as an argument to `{cmd}`")
    }

    /// How to turn this shape into arguments `cmd` can receive.
    pub(crate) fn remedy(self, cmd: &str) -> String {
        match self {
            Self::Unit => {
                "`()` is nothing, not a word: if the text is meant, write `'()'`".to_string()
            }
            Self::List => format!("use '...' to spread a list into arguments: {cmd} ...$xs"),
            Self::Map => format!(
                "a map is fields rather than one word: pass a field, as in \
                 `{cmd} $m[name]`, or render the whole of it with `{cmd} !{{to-json $m}}`"
            ),
            Self::Block => format!(
                "a block is a computation, not a word: run it and pass what it \
                 gives, as in `{cmd} !{{!$b}}`"
            ),
            Self::Handle => format!(
                "await the concurrent block first (`let r = await $h`), then pass \
                 what it returned, as in `{cmd} $r`"
            ),
            Self::Bytes => {
                "pipe binary data via stdin with to-bytes, or decode to string first".to_string()
            }
        }
    }
}
