//! User handler frames. A shell's stack of them is ordered innermost last;
//! argv builtins stand beneath it.

use super::{Handlers, Value};
use crate::builtin::BuiltinEntry;
use serde::{Deserialize, Serialize};

/// One frame of the handler stack. A named arm is given `args`, a catch-all
/// `name` and `args`. The marshalled frame holds flat values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum HandlerFrame<V = Value> {
    /// `within [handlers: …, handler: …]`: in force for the body.
    Within {
        arms: Vec<(String, V)>,
        catch_all: Option<V>,
    },
    /// Host-installed: retained between units.
    Persistent((String, V)),
}

impl<V> HandlerFrame<V> {
    pub(crate) fn arms(&self) -> &[(String, V)] {
        match self {
            Self::Within { arms, .. } => arms,
            Self::Persistent(arm) => std::slice::from_ref(arm),
        }
    }

    pub(crate) fn catch_all(&self) -> Option<&V> {
        match self {
            Self::Within { catch_all, .. } => catch_all.as_ref(),
            Self::Persistent(_) => None,
        }
    }

    /// Whether this is the persistent frame for `name`.
    pub(crate) fn is_persistent_for(&self, name: &str) -> bool {
        matches!(self, Self::Persistent((bound, _)) if bound == name)
    }
}

pub(crate) enum HandlerLookup {
    Arm {
        thunk: Value,
        /// The arm is a `handler:`, and is told the name.
        catch_all: bool,
        /// The handlers outside its frame: all that are in force while it runs.
        outer: Handlers,
    },
    ArgvBuiltin(BuiltinEntry),
}
