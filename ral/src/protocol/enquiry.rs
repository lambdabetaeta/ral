//! REPL editor, plugin state and clipboard enquiries.

use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, UnsignedInt, exact_keys, field, record_map};
use ral_core::fact::DecodeFailure;
use ral_core::ty::{Ty, Typed, closed_record};
use ral_core::{memoized_ty, record, variant};

use super::rc::Keymap;

/// One request to the host's editor context.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EditorOp {
    Get,
    Set {
        text: Option<String>,
        cursor: Option<usize>,
    },
    SetLbuffer(String),
    Insert(String),
    Push,
    Accept,
    Ghost(String),
    Highlight(Vec<HighlightReq>),
    /// The entries that start with `prefix`, latest first and once each.
    History {
        prefix: String,
        limit: Option<usize>,
    },
    Parse,
}

/// A span as a plugin asked for it: `start`/`end` floored at zero, clamped by
/// the host against the text it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HighlightReq {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) style: String,
}

record!(HighlightReq {
    start: "start",
    end: "end",
    style: "style",
});

/// The `` `get `` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorSnapshot {
    pub(crate) text: String,
    /// A character offset.
    pub(crate) cursor: usize,
    pub(crate) keymap: Keymap,
}

impl Typed for EditorSnapshot {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("text", Ty::string()),
            ("cursor", Ty::int()),
            ("keymap", Keymap::ty()),
        ]))
    }
}

impl Datum for EditorSnapshot {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("text".into(), self.text.encode()),
            ("cursor".into(), UnsignedInt(self.cursor).encode()),
            ("keymap".into(), self.keymap.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["text", "cursor", "keymap"])?;
        Ok(Self {
            text: field(v, "text")?,
            cursor: field::<UnsignedInt<_>>(v, "cursor")?.0,
            keymap: field(v, "keymap")?,
        })
    }
}

/// A copy for the host to make; `osc52` is whether the terminal may be asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClipboardReq {
    pub(crate) text: String,
    pub(crate) osc52: bool,
}

record!(ClipboardReq {
    text: "text",
    osc52: "osc52",
});

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Enquiry {
    Editor(EditorOp),
    /// The running plugin's state cell: read, then written.
    State,
    SetState(FOValue),
    Clipboard(ClipboardReq),
}

impl Enquiry {
    /// The grant the builtin putting it needs.
    pub(crate) fn flag(&self) -> Flag {
        let verb = match self {
            Self::State
            | Self::Editor(EditorOp::Get | EditorOp::History { .. } | EditorOp::Parse) => {
                EditorVerb::Read
            }
            Self::Editor(_) | Self::SetState(_) | Self::Clipboard(_) => EditorVerb::Write,
        };
        Flag::Editor(verb)
    }
}

impl From<EditorOp> for Enquiry {
    fn from(op: EditorOp) -> Self {
        Self::Editor(op)
    }
}

impl From<ClipboardReq> for Enquiry {
    fn from(req: ClipboardReq) -> Self {
        Self::Clipboard(req)
    }
}

variant!(EditorOp {
    Get: "get",
    Set { text: "text", cursor: "cursor" }: "set",
    SetLbuffer(String): "set-lbuffer",
    Insert(String): "insert",
    Push: "push",
    Accept: "accept",
    Ghost(String): "ghost",
    Highlight(Vec<HighlightReq>): "highlight",
    History { prefix: "prefix", limit: "limit" }: "history",
    Parse: "parse",
});

variant!(Enquiry {
    Editor(EditorOp): "repl-editor",
    State: "repl-state",
    SetState(FOValue): "repl-set-state",
    Clipboard(ClipboardReq): "repl-clipboard",
});

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::datum::tag;
    use ral_core::fact::{DecodeCause, Expected, Found};

    #[test]
    fn requests_round_trip() {
        for request in [
            Enquiry::Editor(EditorOp::Get),
            Enquiry::Editor(EditorOp::Set {
                text: Some("ls".into()),
                cursor: Some(usize::MAX),
            }),
            Enquiry::Editor(EditorOp::Highlight(vec![HighlightReq {
                start: 0,
                end: 2,
                style: "command".into(),
            }])),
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

    /// A handler reads the cursor as an Int, though the host holds a `usize`.
    #[test]
    fn editor_snapshot_uses_a_written_int_cursor() {
        let snapshot = EditorSnapshot {
            text: "ab".into(),
            cursor: 2,
            keymap: Keymap::Emacs,
        };
        let wire = snapshot.clone().encode();
        assert_eq!(wire.field("cursor"), Some(&2_i64.encode()));
        assert_eq!(EditorSnapshot::decode(&wire), Ok(snapshot));
    }

    /// A state of unit is a state; elsewhere a missing payload is refused.
    #[test]
    fn only_the_state_cell_takes_unit() {
        for payload in [None, Some(FOValue::Unit)] {
            let state = Enquiry::decode(&tag("repl-set-state", payload.clone()));
            assert_eq!(state, Ok(Enquiry::SetState(FOValue::Unit)));
            for label in ["set", "set-lbuffer", "insert", "ghost", "highlight"] {
                assert_eq!(
                    EditorOp::decode(&tag(label, payload.clone())),
                    Err(DecodeFailure::new(DecodeCause::MissingPayload(
                        label.into()
                    )))
                );
            }
        }
    }

    #[test]
    fn a_malformed_edit_preserves_the_field_and_payload() {
        let edit = record_map(vec![
            ("text".into(), None::<String>.encode()),
            ("cursor".into(), tag("some", Some(false.encode()))),
        ]);
        assert_eq!(
            EditorOp::decode(&tag("set", Some(edit))),
            Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Record(vec!["high".into(), "low".into()]),
                found: Found::Bool(false),
            })
            .payload("some")
            .field("cursor")
            .payload("set")),
        );
    }
}
