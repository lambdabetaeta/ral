//! The editor context the host installs around a plugin hook's dispatch, and
//! the `` `repl-editor `` requests the engine's `_ed-*` builtins put to it.
//!
//! ## Cursor unit
//!
//! Every cursor offset on this surface — [`EditorState::cursor`], the
//! [`Span`] carried by [`HighlightSpan`], and the second field of
//! [`PluginOutputs::pushed_buffer`] — is a **character** offset into the
//! buffer text, not a byte offset.  rustyline's own API uses byte offsets;
//! the REPL frontend converts at the boundary so plugin code never has to
//! think about UTF-8.  Use [`ral_core::text::char_to_byte`] and
//! [`ral_core::text::byte_to_char`] for the conversion.

use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::Reason;
use std::sync::Arc;

use super::super::completion::parse_at;
use super::super::frontend::EditBuffer;
use super::super::highlight_style::{style_ansi, style_names};
use crate::protocol::enquiry::{EditorOp, EditorSnapshot};
use crate::protocol::failure::{EditorFailure, RalFailure};
use crate::protocol::rc::Keymap;

/// Line editor state visible to plugins.  `cursor` is a character offset
/// into `text` (see the module-level note on cursor units), never past its
/// end: [`Self::new`] and [`PluginContext::apply`] are its only writers.
#[derive(Debug, Clone, Default)]
pub struct EditorState {
    text: std::string::String,
    cursor: usize,
    keymap: Keymap,
}

impl EditorState {
    pub fn new(text: std::string::String, cursor: usize, keymap: Keymap) -> Self {
        Self {
            cursor: cursor.min(text.chars().count()),
            text,
            keymap,
        }
    }
}

impl From<EditorState> for EditBuffer {
    fn from(EditorState { text, cursor, .. }: EditorState) -> Self {
        Self { text, cursor }
    }
}

/// A half-open character range `[start, start+len)` into buffer text.
///
/// The only constructor, [`Span::clamped`], orders its two endpoints and
/// clamps both to `[0, bound]`, so the stored range is always valid for a
/// slice of length `bound`: an inverted (`start > end`) or out-of-range
/// input folds to an in-bounds range rather than producing a panicking
/// slice.  The fields are private; the invariant cannot be bypassed.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    start: usize,
    len: usize,
}

impl Span {
    /// Build a span from two character offsets and the text's character count
    /// `bound`.  See the struct invariant for the ordering and clamping applied.
    pub fn clamped(a: usize, b: usize, bound: usize) -> Self {
        let start = a.min(b).min(bound);
        let end = a.max(b).min(bound);
        Self {
            start,
            len: end - start,
        }
    }

    /// Re-clamp the range against a (possibly smaller) `bound`, so a range
    /// minted against one character count stays valid for a slice of a
    /// different one.
    pub fn clamp_to(self, bound: usize) -> Self {
        let start = self.start.min(bound);
        Self {
            start,
            len: self.len.min(bound - start),
        }
    }

    /// The half-open range `start..start+len`, in `0..=bound` for the
    /// `bound` it was clamped with.
    pub fn range(self) -> std::ops::Range<usize> {
        self.start..self.start + self.len
    }
}

/// A highlight span submitted by a plugin, its style resolved to the ANSI
/// escape that paints it.  The character range is carried by [`Span`] (see
/// module note on cursor units), which keeps it ordered and in bounds.
#[derive(Debug, Clone)]
pub struct HighlightSpan {
    pub span: Span,
    pub ansi: &'static str,
}

/// Effects produced by a plugin handler that the runtime applies after the
/// call returns.  Default-initialised before each call; populated only by the
/// handler via `_ed-*` builtins.
#[derive(Debug, Clone, Default)]
pub struct PluginOutputs {
    pub ghost_text: Option<std::string::String>,
    pub highlight_spans: Vec<HighlightSpan>,
    /// `_ed-push` saves the current buffer here for the runtime to
    /// stash on the buffer stack.  The second field is a character offset
    /// into the saved text (see module note on cursor units).
    pub pushed_buffer: Option<(std::string::String, usize)>,
    /// `_ed-accept` sets this; the runtime treats the post-call buffer
    /// as if the user pressed Enter.
    pub accept_line: bool,
}

/// The editor context of one plugin hook's dispatch: the live buffer, what
/// the handler may read, what it produced, and the plugin's state cell.
#[derive(Debug, Clone, Default)]
pub struct PluginContext {
    pub editor_state: EditorState,
    pub history: Arc<[std::string::String]>,
    pub outputs: PluginOutputs,
    pub state_cell: Option<FOValue>,
}

/// Split `text` at a character-offset `cursor` into the substrings left and
/// right of it.
pub(crate) fn split_at_cursor(text: &str, cursor: usize) -> (String, String) {
    let left: String = text.chars().take(cursor).collect();
    let right: String = text.chars().skip(cursor).collect();
    (left, right)
}

fn unknown_style(style: std::string::String) -> Error {
    Error::new(Reason::host(&RalFailure::Editor(
        EditorFailure::UnknownStyle {
            style,
            offered: style_names().map(str::to_owned).collect(),
        },
    )))
}

impl PluginContext {
    /// Answer one request, refusing a highlight span of an unknown style.
    pub(crate) fn apply(&mut self, op: EditorOp) -> Result<FOValue, Error> {
        let st = &mut self.editor_state;
        match op {
            EditorOp::Get => {
                return Ok(EditorSnapshot {
                    text: st.text.clone(),
                    cursor: st.cursor,
                    keymap: st.keymap,
                }
                .encode());
            }
            EditorOp::History => return Ok(self.history.to_vec().encode()),
            EditorOp::StateGet => return Ok(self.state_cell.clone().encode()),
            EditorOp::Parse => {
                return Ok(parse_at(&st.text, st.cursor).unwrap_or_default().encode());
            }
            EditorOp::Set { text, cursor } => {
                if let Some(text) = text {
                    st.text = text;
                }
                st.cursor = cursor.unwrap_or(st.cursor);
            }
            EditorOp::SetLbuffer(left) => {
                let (_, right) = split_at_cursor(&st.text, st.cursor);
                st.cursor = left.chars().count();
                st.text = format!("{left}{right}");
            }
            EditorOp::Insert(s) => {
                let (left, right) = split_at_cursor(&st.text, st.cursor);
                st.cursor += s.chars().count();
                st.text = format!("{left}{s}{right}");
            }
            EditorOp::Push => {
                let text = std::mem::take(&mut st.text);
                self.outputs.pushed_buffer = Some((text, std::mem::take(&mut st.cursor)));
            }
            EditorOp::Accept => self.outputs.accept_line = true,
            EditorOp::Ghost(text) => self.outputs.ghost_text = (!text.is_empty()).then_some(text),
            EditorOp::Highlight(spans) => {
                let bound = st.text.chars().count();
                self.outputs.highlight_spans = spans
                    .into_iter()
                    .map(|h| {
                        Ok(HighlightSpan {
                            span: Span::clamped(h.start, h.end, bound),
                            ansi: style_ansi(&h.style).ok_or_else(|| unknown_style(h.style))?,
                        })
                    })
                    .collect::<Result<_, Error>>()?;
            }
            EditorOp::StateSet(v) => self.state_cell = Some(v),
        }
        st.cursor = st.cursor.min(st.text.chars().count());
        Ok(FOValue::Unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::enquiry::HighlightReq;
    use ral_core::fact::CommandAt;

    fn with_text(text: &str) -> PluginContext {
        let mut pc = PluginContext::default();
        pc.editor_state.text = text.to_string();
        pc
    }

    /// An over-long cursor clamps to the new text's character count.
    #[test]
    fn set_clamps_over_long_cursor_to_new_len() {
        let mut pc = with_text("");
        pc.apply(EditorOp::Set {
            text: Some("abc".into()),
            cursor: Some(99),
        })
        .expect("a set is always answered");
        assert_eq!(pc.editor_state.cursor, 3);
    }

    /// A shorter text with `keep` cursor leaves no cursor past the end.
    #[test]
    fn set_shorter_text_clamps_kept_cursor() {
        let mut pc = PluginContext {
            editor_state: EditorState::new("hello world".into(), 11, Keymap::Emacs),
            ..PluginContext::default()
        };
        pc.apply(EditorOp::Set {
            text: Some("hi".into()),
            cursor: None,
        })
        .expect("a set is always answered");
        assert_eq!(pc.editor_state.cursor, 2);
    }

    #[test]
    fn parse_answers_the_command_at_the_cursor() {
        let mut pc = PluginContext {
            editor_state: EditorState::new("git ch".into(), 6, Keymap::Emacs),
            ..PluginContext::default()
        };
        let answer = pc.apply(EditorOp::Parse).expect("parse is always answered");
        assert_eq!(
            answer,
            parse_at("git ch", 6).unwrap_or_default().encode(),
            "the host answers what the completer would read"
        );
    }

    #[test]
    fn parse_answers_the_default_record_on_a_lexical_fault() {
        let text = r#"ls "bad\q**"#;
        let mut pc = PluginContext {
            editor_state: EditorState::new(text.into(), text.chars().count(), Keymap::Emacs),
            ..PluginContext::default()
        };
        let answer = pc.apply(EditorOp::Parse).expect("parse is always answered");
        let at = CommandAt::decode(&answer).expect("parse answers a CommandAt");
        assert_eq!(at.words, [] as [String; 0]);
        assert_eq!(at.current, 0);
        assert_eq!(at.offset, 0);
        assert_eq!(at.prefix, "");
        assert_eq!(at.end, 0);
    }

    fn highlight(style: &str) -> EditorOp {
        EditorOp::Highlight(vec![HighlightReq {
            start: 0,
            end: 2,
            style: style.into(),
        }])
    }

    #[test]
    fn an_unknown_style_is_refused_naming_the_offered_styles() {
        let mut pc = with_text("ls");
        let error = pc.apply(highlight("mauve")).expect_err("no such style");
        assert_eq!(
            error.reason,
            Reason::host(&RalFailure::Editor(EditorFailure::UnknownStyle {
                style: "mauve".into(),
                offered: style_names().map(str::to_owned).collect(),
            }))
        );
        assert!(
            pc.outputs.highlight_spans.is_empty(),
            "a refused request records nothing"
        );
    }

    #[test]
    fn a_known_style_resolves_to_its_escape() {
        let mut pc = with_text("ls");
        pc.apply(highlight("command"))
            .expect("command is a known style");
        let [span] = &pc.outputs.highlight_spans[..] else {
            panic!("one span was asked for");
        };
        assert_eq!(Some(span.ansi), style_ansi("command"));
        assert_eq!(span.span.range(), 0..2);
    }
}
