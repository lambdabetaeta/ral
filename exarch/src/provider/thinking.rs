//! How the log is fitted to who reads it, above all: which of its own thoughts
//! a Claude takes back.
//!
//! It signs each over all that came before, the system prompt and the tools
//! included, and refuses the request that sends one behind anything else
//! (<https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>).
//! A thought may be left out, but only with all before it or all after it. No
//! other maker documents such a check, and two demand thoughts back: `DeepSeek`
//! the reasoning of every turn, where a request has tools, and Gemini from 3 on
//! the signature of each step's first call since the last prompt, for which genai
//! puts Google's placeholder where there is none.
//!
//! No service takes a signature it did not make. A Claude's goes to any Claude,
//! which passes over those it can't read; for others it is safe with the same
//! model under the same credential alone. So are the blocks of a tool that
//! Gemini ran itself, which are signed and which no one else can read.
//!
//! A Claude takes in a call's id only letters, digits, `_` and `-`, and no id
//! twice, which other makers do not promise: their calls are named anew for it,
//! as for any other model. A model's own ids go back unchanged, for it may want
//! its own form, and a Claude's thoughts are signed over every Claude's.

use super::genai_request::{digest, tool_defs};
use super::identity::is_claude;
use super::{ModelProtocol, Provider, ReplyAuthor, Toolset};
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage, ChatRole, ContentPart, CustomPart};
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::HashMap;

/// Who reads a request, and so writes its reply under `label`.
pub(crate) struct Reader {
    pub(crate) label: ReplyAuthor,
    sees: bool,
    /// Its service refuses a reply that says nothing of reasoning (`DeepSeek`).
    wants_reasoning: bool,
}

impl Provider {
    /// Who would read a request sent now. A cleared credential signs as nobody (`""`).
    pub(crate) fn reader(&self, offered: Toolset, search: bool) -> Reader {
        let service = &self.account.service;
        let adapter = service.model_protocol.adapter_for_model(self.model());
        let tools = tool_defs(adapter, service.hosted_search, offered, search);
        let held = self.account.credential();
        let signer = held.map_or_default(|held| held.signer.clone());
        self.reader_under(signer, digest(&tools))
    }

    /// The reader under the credential `signer`, offered the tools of digest `tools`.
    pub(super) fn reader_under(&self, signer: String, tools: String) -> Reader {
        let protocol = &self.account.service.model_protocol;
        Reader {
            label: ReplyAuthor {
                signer,
                model: self.model().to_owned(),
                tools,
                sendable: None,
            },
            sees: self.selected.sees,
            wants_reasoning: *protocol == ModelProtocol::Fixed(AdapterKind::DeepSeek),
        }
    }
}

impl Reader {
    /// Leave in `messages`, turn `turn` written by `by`, what this reader takes.
    /// `folded` says that what came before them has changed since.
    pub(crate) fn fit(
        &self,
        turn: u64,
        messages: &mut [ChatMessage],
        by: Option<&ReplyAuthor>,
        folded: bool,
    ) {
        let me = &self.label.model;
        if by.is_some_and(|by| by.model != *me && !(is_claude(&by.model) && is_claude(me))) {
            name_calls(turn, messages);
        }
        for message in messages {
            self.screen(message, by, folded);
        }
    }

    /// Leave in `message` a line for each picture this reader cannot see and the
    /// thoughts it takes back, and stand a stub in for an assistant's message
    /// with nothing substantive.
    fn screen(&self, message: &mut ChatMessage, by: Option<&ReplyAuthor>, folded: bool) {
        // Whoever reads them: the others are signed over less than was sent.
        if let Some(kept) = by.and_then(|by| by.sendable) {
            keep_thoughts(message, kept);
        }
        if !self.sees {
            for part in &mut message.content {
                if matches!(part, ContentPart::Binary(_)) {
                    *part = ContentPart::Text("[not shown: you cannot see pictures]".into());
                }
            }
        }
        let own =
            by.is_some_and(|by| by.model == self.label.model && by.signer == self.label.signer);
        if !own {
            drop_server_blocks(message);
        }
        if is_claude(&self.label.model) {
            let signed_here =
                by.is_some_and(|by| is_claude(&by.model) && by.tools == self.label.tools);
            if folded || !signed_here {
                keep_thoughts(message, 0);
            }
        } else if !own {
            unsign(message);
        }
        if message.role != ChatRole::Assistant {
            return;
        }
        if !substantive(message) {
            let thoughts = std::mem::take(&mut message.content)
                .into_iter()
                .filter(thinks);
            let stub = ContentPart::Text(EMPTY_ASSISTANT_STUB.into());
            message.content = thoughts.chain([stub]).collect();
        }
        // It wants the field on every turn, and a stopped answer has no thoughts.
        if self.wants_reasoning && !message.content.contains_reasoning_content() {
            let empty = ContentPart::ReasoningContent(String::new());
            message.content.push(empty);
        }
    }
}

/// Name each call by its turn and its place in it, `t12_0`, and each result as
/// its call.
fn name_calls(turn: u64, messages: &mut [ChatMessage]) {
    let mut names = HashMap::new();
    for part in messages.iter_mut().flat_map(|message| &mut message.content) {
        match part {
            ContentPart::ToolCall(call) => {
                let name = format!("t{turn}_{}", names.len());
                names.insert(std::mem::replace(&mut call.call_id, name.clone()), name);
            }
            ContentPart::ToolResponse(response) => {
                if let Some(name) = names.get(&response.call_id) {
                    response.call_id.clone_from(name);
                }
            }
            _ => {}
        }
    }
}

/// Stands in for an assistant message that would serialise to no substantive
/// content.  Anthropic rejects an empty assistant turn once a later message
/// makes it non-final, and the empty nudge appends a user prompt right after.
pub(crate) const EMPTY_ASSISTANT_STUB: &str = "(no content)";

fn substantive(message: &ChatMessage) -> bool {
    message.content.iter().any(|p| match p {
        ContentPart::Text(t) => !t.trim().is_empty(),
        ContentPart::ToolCall(_) | ContentPart::Binary(_) | ContentPart::ToolResponse(_) => true,
        // Reasoning and thought signatures ride alongside real content,
        // never as it: alone they are not a renderable turn.
        ContentPart::ThoughtSignature(_)
        | ContentPart::ReasoningContent(_)
        | ContentPart::Custom(_) => false,
    })
}

/// Take the signed thoughts out, and leave the plain text of the reasoning:
/// `DeepSeek` asks for it with every turn.
fn unsign(message: &mut ChatMessage) {
    unmirror(message);
    let parts = std::mem::take(&mut message.content).into_iter();
    message.content = parts.filter(|part| !opens_thought(part)).collect();
}

/// Take out the blocks of the tools the maker ran itself: the custom parts that
/// are no thought.
fn drop_server_blocks(message: &mut ChatMessage) {
    let parts = std::mem::take(&mut message.content).into_iter();
    message.content = parts
        .filter(|part| !matches!(part, ContentPart::Custom(_)) || opens_thought(part))
        .collect();
}

/// genai repeats a reply's signatures on its first tool call, and sends those if
/// it finds no others.
fn unmirror(message: &mut ChatMessage) {
    for part in &mut message.content {
        if let ContentPart::ToolCall(call) = part {
            call.thought_signatures = None;
        }
    }
}

/// Take every thought but the first `kept` out of a Claude's `message`.
///
/// A thought is a signature and the text after it, or one opaque block.
/// Reasoning that nobody signed is none that could be sent back.
pub(crate) fn keep_thoughts(message: &mut ChatMessage, kept: usize) {
    let mut thought = 0;
    unmirror(message);
    let parts = std::mem::take(&mut message.content).into_iter();
    message.content = parts
        .filter(|part| match part {
            ContentPart::ReasoningContent(_) => (1..=kept).contains(&thought),
            part if opens_thought(part) => {
                thought += 1;
                thought <= kept
            }
            _ => true,
        })
        .collect();
}

fn thinks(part: &ContentPart) -> bool {
    matches!(part, ContentPart::ReasoningContent(_)) || opens_thought(part)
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

/// How a streamed reply's thoughts stand among its other blocks, read from
/// response frames: genai puts every thought first and drops Claude's server
/// tool blocks, so one that followed another block would be sent behind less
/// than it was signed over.
#[derive(Default)]
pub(super) struct Order {
    leading: usize,
    others: bool,
    interleaved: bool,
}

/// Block boundaries in Anthropic frames or gateway `reasoning_details` chunks.
#[derive(Deserialize)]
struct Frame {
    content_block: Option<ContentBlock>,
    #[serde(default)]
    choices: Vec<ChunkChoice>,
}

#[derive(Deserialize)]
struct ContentBlock {
    r#type: String,
    signature: Option<String>,
}

#[derive(Deserialize)]
struct ChunkChoice {
    delta: Option<ChunkDelta>,
}

#[derive(Deserialize)]
struct ChunkDelta {
    content: Option<String>,
    tool_calls: Option<Vec<IgnoredAny>>,
    reasoning_details: Option<Vec<ContentBlock>>,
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
    use crate::provider::{Account, Pool};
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
    fn a_thought_without_an_answer_goes_back_before_the_stub() {
        let engine = Pool::direct_for_test();
        let claude = "claude-opus-5-6";
        let provider = engine.keyed_for_test(&Account::built_in("anthropic"), "key", claude);
        let reader = provider.reader(Toolset::default(), false);
        let thought = [
            ContentPart::ThoughtSignature("signed".into()),
            ContentPart::ReasoningContent("weighing".into()),
        ];
        let stub = ContentPart::Text(EMPTY_ASSISTANT_STUB.into());
        let thought = |last: ContentPart| MessageContent::from([&thought[..], &[last]].concat());
        for (folded, sent) in [
            (false, thought(stub.clone())),
            (true, MessageContent::from(vec![stub])),
        ] {
            let mut message = ChatMessage::assistant(thought(ContentPart::Text("\n".into())));
            reader.screen(&mut message, Some(&reader.label), folded);
            assert_eq!(
                serde_json::to_value(message.content).unwrap(),
                serde_json::to_value(sent).unwrap()
            );
        }
    }

    #[test]
    fn deepseek_alone_is_sent_an_empty_thought_where_there_is_none() {
        let engine = Pool::direct_for_test();
        for (service, sent) in [("deepseek", &[""][..]), ("openrouter", &[])] {
            let mut stopped = ChatMessage::assistant("half an answer");
            let provider = engine.keyed_for_test(&Account::built_in(service), "key", "m");
            let reader = provider.reader(Toolset::default(), false);
            reader.screen(&mut stopped, None, false);
            assert_eq!(stopped.content.reasoning_contents(), sent, "{service}");
        }
    }

    #[test]
    fn another_makers_reasoning_goes_without_its_signature() {
        let mut message = ChatMessage::assistant(MessageContent::from(vec![
            ContentPart::ThoughtSignature("one".into()),
            ContentPart::ReasoningContent("plain".into()),
            custom(json!({"type": "reasoning.encrypted", "data": "two"})),
        ]));
        unsign(&mut message);
        assert_eq!(message.content.reasoning_contents(), ["plain"]);
        assert_eq!(message.content.len(), 1);
    }

    #[test]
    fn a_server_tools_blocks_are_taken_out_and_the_thoughts_are_left() {
        let thought = json!({"type": "reasoning.encrypted", "data": "d"});
        let mut message = ChatMessage::assistant(MessageContent::from(vec![
            custom(json!({"toolCall": {}, "thoughtSignature": "s"})),
            custom(thought.clone()),
            ContentPart::Text("answer".into()),
        ]));
        drop_server_blocks(&mut message);
        assert_eq!(
            serde_json::to_value(&message.content).unwrap(),
            serde_json::to_value(MessageContent::from(vec![
                custom(thought),
                ContentPart::Text("answer".into()),
            ]))
            .unwrap()
        );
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
