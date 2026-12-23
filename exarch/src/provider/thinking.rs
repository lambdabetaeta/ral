//! Which of its own thoughts a Claude takes back.
//!
//! It signs each over all that came before, the system prompt and the tools
//! included, and refuses the request that sends one behind anything else
//! (<https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>).
//! A thought may be left out, but only with all before it or all after it. No
//! other maker documents such a check, and `DeepSeek` and Gemini refuse a
//! request that lacks a thought.

use genai::chat::{ChatMessage, ContentPart, CustomPart};
use serde::Deserialize;
use serde::de::IgnoredAny;

/// Take every thought but the first `kept` out of a Claude's `message`.
///
/// A thought is a signature and the text after it, or one opaque block.
/// Reasoning that nobody signed is none that could be sent back.
pub(crate) fn keep_thoughts(message: &mut ChatMessage, kept: usize) {
    let mut thought = 0;
    let mut keep = |part: &mut ContentPart| match part {
        ContentPart::ReasoningContent(_) => (1..=kept).contains(&thought),
        // genai repeats the signatures here, and sends them if it finds no others.
        ContentPart::ToolCall(call) => {
            call.thought_signatures = None;
            true
        }
        part if opens_thought(part) => {
            thought += 1;
            thought <= kept
        }
        _ => true,
    };
    let parts = std::mem::take(&mut message.content).into_iter();
    message.content = parts
        .filter_map(|mut part| keep(&mut part).then_some(part))
        .collect();
}

fn opens_thought(part: &ContentPart) -> bool {
    let opaque = |custom: &CustomPart| {
        custom
            .typ()
            .is_some_and(|typ| typ.ends_with("thinking") || typ.starts_with("reasoning."))
    };
    match part {
        ContentPart::ThoughtSignature(_) => true,
        ContentPart::Custom(custom) => opaque(custom),
        _ => false,
    }
}

/// How a streamed reply's thoughts stand among its other blocks, read off the
/// wire frames: genai puts every thought first, and drops the server's own tool
/// blocks, so one that followed another block would be sent behind less than it
/// was signed over.
#[derive(Default)]
pub(super) struct Order {
    leading: usize,
    others: bool,
    interleaved: bool,
}

/// What of a frame opens or completes a block: Anthropic's own, or the gateway
/// chunk that carries a Claude's thoughts as `reasoning_details`.
#[derive(Deserialize)]
struct Frame {
    content_block: Option<Kind>,
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Kind {
    r#type: String,
    signature: Option<String>,
}

#[derive(Deserialize)]
struct Choice {
    delta: Option<Piece>,
}

#[derive(Deserialize)]
struct Piece {
    content: Option<String>,
    tool_calls: Option<Vec<IgnoredAny>>,
    reasoning_details: Option<Vec<Kind>>,
}

impl Order {
    pub(super) fn frame(&mut self, data: &str) {
        let Ok(frame) = serde_json::from_str::<Frame>(data) else {
            return;
        };
        if let Some(block) = frame.content_block {
            self.block(block.r#type.ends_with("thinking"));
        }
        for piece in frame.choices.into_iter().filter_map(|choice| choice.delta) {
            for detail in piece.reasoning_details.into_iter().flatten() {
                // A thought comes in pieces, and its signature ends it.
                if detail
                    .signature
                    .is_some_and(|signature| !signature.is_empty())
                    || detail.r#type == "reasoning.encrypted"
                {
                    self.block(true);
                }
            }
            if piece.content.is_some_and(|text| !text.is_empty())
                || piece.tool_calls.is_some_and(|calls| !calls.is_empty())
            {
                self.block(false);
            }
        }
    }

    fn block(&mut self, thought: bool) {
        match (thought, self.others) {
            (false, _) => self.others = true,
            (true, false) => self.leading += 1,
            (true, true) => self.interleaved = true,
        }
    }

    /// How many of the reply's thoughts can be sent back; `None` for all.
    pub(super) fn sendable(&self) -> Option<usize> {
        self.interleaved.then_some(self.leading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genai::chat::{MessageContent, ToolCall};
    use serde_json::json;

    fn custom(data: serde_json::Value) -> ContentPart {
        ContentPart::from_custom(data, None)
    }

    /// Anthropic's blocks, then a gateway's chunks.
    #[test]
    fn only_the_thoughts_before_every_other_block_can_be_sent_back() {
        let block = |typ| json!({"type": "content_block_start", "content_block": {"type": typ}});
        let chunk = |delta| json!({"choices": [{"delta": delta}]});
        let text = |text| json!({"reasoning_details": [{"type": "reasoning.text", "text": text}]});
        let signed =
            || json!({"reasoning_details": [{"type": "reasoning.text", "signature": "s"}]});
        let sealed =
            || json!({"reasoning_details": [{"type": "reasoning.encrypted", "data": "d"}]});
        for (frames, sendable) in [
            (
                vec![
                    block("thinking"),
                    block("redacted_thinking"),
                    block("tool_use"),
                ],
                None,
            ),
            (
                vec![
                    block("thinking"),
                    block("server_tool_use"),
                    block("thinking"),
                ],
                Some(1),
            ),
            (vec![block("text"), block("thinking")], Some(0)),
            (
                vec![
                    chunk(text("a")),
                    chunk(signed()),
                    chunk(sealed()),
                    chunk(json!({"content": "so"})),
                ],
                None,
            ),
            (
                vec![
                    chunk(signed()),
                    chunk(json!({"content": "", "tool_calls": null})),
                    chunk(sealed()),
                    chunk(json!({"tool_calls": [{}]})),
                    chunk(signed()),
                ],
                Some(2),
            ),
        ] {
            let mut order = Order::default();
            for frame in &frames {
                order.frame(&frame.to_string());
            }
            assert_eq!(order.sendable(), sendable, "{frames:?}");
        }
    }

    #[test]
    fn a_thought_goes_whole_and_nothing_else_with_it() {
        let call = |signatures: Option<Vec<String>>| {
            ContentPart::ToolCall(ToolCall {
                call_id: "call".into(),
                fn_name: "ral".into(),
                fn_arguments: json!({}),
                thought_signatures: signatures,
            })
        };
        let parts = || {
            [
                ContentPart::ReasoningContent("unsigned".into()),
                ContentPart::ThoughtSignature("one".into()),
                ContentPart::ReasoningContent("first".into()),
                custom(json!({"type": "redacted_thinking", "data": "second"})),
                custom(json!({"type": "reasoning.text", "text": "third"})),
                ContentPart::Text("answer".into()),
                call(None),
            ]
        };
        for (kept, expected) in [(0, &[5, 6][..]), (1, &[1, 2, 5, 6]), (2, &[1, 2, 3, 5, 6])] {
            let mut sent = parts();
            sent[6] = call(Some(vec!["one".into()]));
            let mut message = ChatMessage::assistant(MessageContent::from(sent.to_vec()));
            keep_thoughts(&mut message, kept);
            let expected: Vec<_> = expected.iter().map(|at| parts()[*at].clone()).collect();
            assert_eq!(
                serde_json::to_value(&message.content).unwrap(),
                serde_json::to_value(MessageContent::from(expected)).unwrap()
            );
        }
    }
}
