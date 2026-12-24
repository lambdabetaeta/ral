//! REPL history, plugin state and clipboard enquiries.

use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;

/// A copy for the host to make; `osc52` is whether the terminal may be asked.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub(crate) struct ClipboardReq {
    pub(crate) text: String,
    pub(crate) osc52: bool,
}

#[derive(Debug, Clone, PartialEq, Datum)]
pub(crate) enum Enquiry {
    /// The entries that start with `prefix`, latest first and once each.
    #[datum("repl-history")]
    History {
        prefix: String,
        limit: Option<usize>,
    },
    /// The running plugin's state cell: read, then written.
    #[datum("repl-state")]
    State,
    #[datum("repl-set-state")]
    SetState(FOValue),
    #[datum("repl-clipboard")]
    Clipboard(ClipboardReq),
}

impl Enquiry {
    /// The grant the builtin putting it needs.
    pub(crate) fn flag(&self) -> Flag {
        let verb = match self {
            Self::State | Self::History { .. } => EditorVerb::Read,
            Self::SetState(_) | Self::Clipboard(_) => EditorVerb::Write,
        };
        Flag::Editor(verb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::datum::tag;

    #[test]
    fn requests_round_trip() {
        for request in [
            Enquiry::History {
                prefix: "ls".into(),
                limit: Some(usize::MAX),
            },
            Enquiry::State,
            Enquiry::SetState(FOValue::Unit),
            Enquiry::SetState(FOValue::Int { value: 3 }),
            Enquiry::Clipboard(ClipboardReq {
                text: "hi".into(),
                osc52: true,
            }),
        ] {
            assert_eq!(Enquiry::decode(&request.clone().encode()), Ok(request));
        }
    }

    /// A state of unit is a state.
    #[test]
    fn the_state_cell_takes_unit() {
        for payload in [None, Some(FOValue::Unit)] {
            let state = Enquiry::decode(&tag("repl-set-state", payload));
            assert_eq!(state, Ok(Enquiry::SetState(FOValue::Unit)));
        }
    }
}
