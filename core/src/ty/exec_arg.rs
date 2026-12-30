//! A program's argument is a word: the heads of the kind `scalar`. The checker
//! asks this of type heads, the spawn of value heads. A handler takes what its
//! command name takes, so one for an argv builtin takes all but `Unit`.

use super::Head;
use crate::data::datum::Datum;

/// A shape the exec boundary refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum RefusedArg {
    /// `Unit`.
    Unit,
    /// A list.
    List,
    /// A map or record.
    Map,
    /// A tagged value.
    Variant,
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
            Head::Variant => Some(Self::Variant),
            Head::Bool | Head::Int | Head::Float | Head::String => None,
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
                "a map is many values rather than one word: pass one, as in `{cmd} $r[name]` \
                 for a record's field or `{cmd} $m[$k]` for a map's entry, or render the \
                 whole of it with `{cmd} !{{to-json $m}}`"
            ),
            Self::Variant => format!(
                "a tag is data, not a word: take its value out with `case`, or, \
                 if the text is meant, write `{cmd} !{{str $t}}`"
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::Kind;
    use strum::VariantArray;

    #[test]
    fn a_word_is_a_scalar() {
        for &head in Head::VARIANTS {
            assert_eq!(
                RefusedArg::of_head(head).is_none(),
                Kind::Scalar.admits(head),
                "{head:?}"
            );
        }
    }
}
