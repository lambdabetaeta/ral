//! The REPL's three enquiry classes, typed once for both ends: the engine
//! encodes a request, the host decodes it, and back.
//!
//! - `` `repl-editor `` — the `_ed-*` builtins' reads and writes of the editor
//!   context the host installs around a plugin hook's dispatch;
//! - `` `repl-plugin `` — the installer telling the host a vetted plugin's
//!   first-order manifest before committing it, which the host may refuse;
//! - `` `repl-clipboard `` — `_ed-clipboard`'s copy, which the host performs.

use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, tag, untag};
use ral_core::fact::{
    DecodeCause, DecodeFailure, Expected, Found, ShapeFailure, UnexpectedPayload, UnknownTag,
};
use ral_core::record;

use super::manifest::Manifest;
use super::rc::Keymap;

const EDITOR: &str = "repl-editor";
const PLUGIN: &str = "repl-plugin";
const CLIPBOARD: &str = "repl-clipboard";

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

record!(typed EditorSnapshot {
    text: "text",
    cursor: "cursor",
    keymap: "keymap",
});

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

impl Datum for EditorOp {
    fn encode(self) -> FOValue {
        match self {
            Self::Get => tag("get", None),
            Self::Set { text, cursor } => tag(
                "set",
                Some(FOValue::Map {
                    entries: vec![
                        ("text".into(), text.encode()),
                        ("cursor".into(), cursor.encode()),
                    ]
                    .into(),
                }),
            ),
            Self::SetLbuffer(s) => tag("set-lbuffer", Some(s.encode())),
            Self::Insert(s) => tag("insert", Some(s.encode())),
            Self::Push => tag("push", None),
            Self::Accept => tag("accept", None),
            Self::Ghost(s) => tag("ghost", Some(s.encode())),
            Self::Highlight(spans) => tag("highlight", Some(spans.encode())),
            Self::History => tag("history", None),
            Self::StateGet => tag("state-get", None),
            Self::StateSet(value) => tag("state-set", Some(value)),
            Self::Parse => tag("parse", None),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        use ral_core::data::datum::{exact_keys, field};
        const TAGS: &[&str] = &[
            "get",
            "set",
            "set-lbuffer",
            "insert",
            "push",
            "accept",
            "ghost",
            "highlight",
            "history",
            "state-get",
            "state-set",
            "parse",
        ];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            "get" => bare(label, payload).map(|()| Self::Get),
            "set" => {
                let p = carried(label, payload)?;
                (|| {
                    exact_keys(p, &["text", "cursor"])?;
                    Ok(Self::Set {
                        text: field(p, "text")?,
                        cursor: field(p, "cursor")?,
                    })
                })()
                .map_err(|why: DecodeFailure| why.payload(label))
            }
            "set-lbuffer" => datum(label, payload).map(Self::SetLbuffer),
            "insert" => datum(label, payload).map(Self::Insert),
            "push" => bare(label, payload).map(|()| Self::Push),
            "accept" => bare(label, payload).map(|()| Self::Accept),
            "ghost" => datum(label, payload).map(Self::Ghost),
            "highlight" => datum(label, payload).map(Self::Highlight),
            "history" => bare(label, payload).map(|()| Self::History),
            "state-get" => bare(label, payload).map(|()| Self::StateGet),
            "state-set" => Ok(Self::StateSet(payload.cloned().unwrap_or(FOValue::Unit))),
            "parse" => bare(label, payload).map(|()| Self::Parse),
            _ => Err(unknown(label, TAGS)),
        }
    }
}

impl Datum for Enquiry {
    fn encode(self) -> FOValue {
        match self {
            Self::Editor(op) => tag(EDITOR, Some(op.encode())),
            Self::Plugin(manifest) => tag(PLUGIN, Some(manifest.encode())),
            Self::Clipboard(req) => tag(CLIPBOARD, Some(req.encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        const TAGS: &[&str] = &[EDITOR, PLUGIN, CLIPBOARD];
        let (label, payload) = tagged(v, TAGS)?;
        match label {
            EDITOR => datum(label, payload).map(Self::Editor),
            PLUGIN => datum(label, payload).map(Self::Plugin),
            CLIPBOARD => datum(label, payload).map(Self::Clipboard),
            _ => Err(unknown(label, TAGS)),
        }
    }
}

fn tagged<'a>(
    v: &'a FOValue,
    tags: &[&str],
) -> Result<(&'a str, Option<&'a FOValue>), DecodeFailure> {
    untag(v).ok_or_else(|| {
        DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
            expected: Expected::Tags(tags.iter().map(|tag| (*tag).into()).collect()),
            found: Found::of(v),
        }))
    })
}

fn unknown(tag: &str, tags: &[&str]) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::UnknownTag(UnknownTag {
        tag: tag.into(),
        offered: tags.iter().map(|tag| (*tag).into()).collect(),
    }))
}

fn bare(tag: &str, payload: Option<&FOValue>) -> Result<(), DecodeFailure> {
    payload.map_or(Ok(()), |p| {
        Err(DecodeFailure::new(DecodeCause::UnexpectedPayload(
            UnexpectedPayload {
                tag: tag.into(),
                found: Found::of(p),
            },
        )))
    })
}

fn carried<'a>(tag: &str, payload: Option<&'a FOValue>) -> Result<&'a FOValue, DecodeFailure> {
    payload.ok_or_else(|| DecodeFailure::new(DecodeCause::MissingPayload(tag.into())))
}

fn datum<T: Datum>(tag: &str, payload: Option<&FOValue>) -> Result<T, DecodeFailure> {
    T::decode(carried(tag, payload)?).map_err(|why| why.payload(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every request survives its own round trip.
    #[test]
    fn requests_round_trip() {
        for op in [
            EditorOp::Get,
            EditorOp::Set {
                text: Some("ls".into()),
                cursor: None,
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
    fn a_plugin_enquiry_carries_its_manifest_directly() {
        let manifest = Manifest {
            name: "p".into(),
            hooks: vec![],
            keybindings: vec![],
        };
        assert_eq!(
            Enquiry::Plugin(manifest.clone()).encode(),
            tag(PLUGIN, Some(manifest.encode()))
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
                assert!(EditorOp::decode(&tag(label, payload)).is_err(), "{label}");
            }
        }
    }
}
