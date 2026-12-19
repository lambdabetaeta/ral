//! REPL editor, plugin installation and clipboard enquiries.

use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, UnsignedInt, exact_keys, field, record_map};
use ral_core::fact::DecodeFailure;
use ral_core::ty::{Ty, Typed, closed_record};
use ral_core::{memoized_ty, record, variant};

use super::manifest::Manifest;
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
    History,
    StateGet,
    StateSet(FOValue),
    Parse,
}

/// A request an `_ed-*` builtin puts to the host, and the grant it needs.
pub(crate) trait Gated: Into<Enquiry> {
    fn flag(&self) -> Flag;
}

impl Gated for EditorOp {
    fn flag(&self) -> Flag {
        match self {
            Self::Get | Self::History | Self::StateGet | Self::Parse => {
                Flag::Editor(EditorVerb::Read)
            }
            Self::Set { .. }
            | Self::SetLbuffer(_)
            | Self::Insert(_)
            | Self::Push
            | Self::Accept
            | Self::Ghost(_)
            | Self::Highlight(_)
            | Self::StateSet(_) => Flag::Editor(EditorVerb::Write),
        }
    }
}

impl Gated for ClipboardReq {
    fn flag(&self) -> Flag {
        Flag::Editor(EditorVerb::Write)
    }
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
    Plugin(Manifest),
    Clipboard(ClipboardReq),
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
    History: "history",
    StateGet: "state-get",
    StateSet(FOValue): "state-set",
    Parse: "parse",
});

variant!(Enquiry {
    Editor(EditorOp): "repl-editor",
    Plugin(Manifest): "repl-plugin",
    Clipboard(ClipboardReq): "repl-clipboard",
});

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::datum::tag;
    use ral_core::fact::{DecodeCause, Expected, Found, ValueShape};
    #[test]
    fn requests_round_trip() {
        for op in [
            EditorOp::Get,
            EditorOp::Set {
                text: Some("ls".into()),
                cursor: Some(usize::MAX),
            },
            EditorOp::Highlight(vec![HighlightReq {
                start: 0,
                end: 2,
                style: "command".into(),
            }]),
            EditorOp::StateSet(FOValue::Unit),
            EditorOp::StateSet(FOValue::Int { value: 3 }),
            EditorOp::Parse,
        ] {
            let req = Enquiry::Editor(op);
            assert_eq!(Enquiry::decode(&req.clone().encode()), Ok(req));
        }
        let copy = Enquiry::Clipboard(ClipboardReq {
            text: "hi".into(),
            osc52: true,
        });
        assert_eq!(Enquiry::decode(&copy.clone().encode()), Ok(copy));
        let plugin = Enquiry::Plugin(Manifest {
            name: "p".into(),
            hooks: vec![],
            keybindings: vec![],
        });
        assert_eq!(Enquiry::decode(&plugin.clone().encode()), Ok(plugin));
    }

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

    #[test]
    fn a_plugin_enquiry_carries_its_manifest_directly() {
        let manifest = Manifest {
            name: "p".into(),
            hooks: vec![],
            keybindings: vec![],
        };
        assert_eq!(
            Enquiry::Plugin(manifest.clone()).encode(),
            tag("repl-plugin", Some(manifest.encode()))
        );
    }

    #[test]
    fn an_absent_or_unit_state_payload_is_unit() {
        for payload in [None, Some(FOValue::Unit)] {
            let op = EditorOp::decode(&tag("state-set", payload)).expect("unit is valid state");
            assert_eq!(op, EditorOp::StateSet(FOValue::Unit));
            assert_eq!(op.encode(), tag("state-set", None));
        }
    }

    #[test]
    fn non_unit_editor_requests_still_require_their_payloads() {
        for label in ["set", "set-lbuffer", "insert", "ghost", "highlight"] {
            for payload in [None, Some(FOValue::Unit)] {
                let why = EditorOp::decode(&tag(label, payload)).unwrap_err();
                assert_eq!(why.to_string(), format!("tag {label:?} requires a value"));
                assert_eq!(
                    why,
                    DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
                );
            }
        }
    }

    #[test]
    fn a_malformed_edit_preserves_the_field_and_payload() {
        let value = tag(
            "set",
            Some(record_map(vec![
                ("text".into(), None::<String>.encode()),
                ("cursor".into(), tag("some", Some(false.encode()))),
            ])),
        );
        assert_eq!(
            EditorOp::decode(&value),
            Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Record(vec!["high".into(), "low".into()]),
                found: Found::Bool(false),
            })
            .payload("some")
            .field("cursor")
            .payload("set")),
        );
        let why = EditorOp::decode(&tag("insert", Some(false.encode()))).unwrap_err();
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::String),
                found: Found::Bool(false),
            })
            .payload("insert")
        );
    }
}
