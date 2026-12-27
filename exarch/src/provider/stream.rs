//! Streaming turns and partial-response projection.

use super::allowance;
use super::credential::Kind;
use super::genai_request::{digest, manufacture, tool_defs};
use super::identity::Auth;
use super::request::{Request, complete_options};
use super::retry::{retry_with_backoff, wait_for_cancel};
use super::thinking::Order;
use super::usage::{Usage, usage_from};
use super::{Admission, Backend, Billing, Provider, ProviderError, ReplyAuthor, Submission};
use crate::failure::ServiceFailure;
use futures_util::StreamExt;
use genai::chat::{
    CacheControl, ChatFrameSink, ChatMessage, ChatStreamEvent, FrameCtx, RawFrameRef, StopReason,
    StreamEnd,
};
use genai::resolver::Endpoint;
use genai::{ModelIden, ServiceTarget};
use ral_core::process::Scope;
use ral_core::sync::LockExt;
use serde::Deserialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// One streamed assistant response.
pub struct StepOut {
    pub assistant_message: ChatMessage,
    pub usage: Usage,
    pub stop_reason: StopReason,
    pub served: Served,
    /// Whose thoughts are in it; `None` where it holds no signed one.
    pub reply_author: Option<ReplyAuthor>,
}

/// Who answered a call, as far as the backend says: the response's generation
/// id and, on a router such as `OpenRouter`, the upstream provider it served.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Served {
    #[serde(rename = "id")]
    pub generation: Option<String>,
    pub provider: Option<String>,
}

/// Reads from response frames what genai's normalised events drop: [`Served`],
/// whether the service searched, why a response failed, and for a model that
/// binds its thoughts their [`Order`].
#[derive(Default)]
struct Frames {
    served: Mutex<Served>,
    searched: AtomicBool,
    failed: OnceLock<Value>,
    order: Option<Mutex<Order>>,
}

impl ChatFrameSink for Frames {
    fn on_frame(&self, _: &FrameCtx, frame: RawFrameRef<'_>) {
        if let Some(order) = &self.order {
            order.lock_ignore_poison().frame(frame.data);
        }
        let mut served = self.served.lock_ignore_poison();
        let named = served.generation.is_some() && served.provider.is_some();
        let failed = frame.data.contains("response.failed");
        if named && self.searched.load(Ordering::Relaxed) && !failed {
            return;
        }
        let Ok(data) = serde_json::from_str::<Value>(frame.data) else {
            return;
        };
        if shows_search(&data) {
            self.searched.store(true, Ordering::Relaxed);
        }
        if data.get("type").and_then(Value::as_str) == Some("response.failed")
            && let Some(error) = data.pointer("/response/error")
        {
            let _ = self.failed.set(error.clone());
        }
        if !named && let Ok(head) = Served::deserialize(&data) {
            served.generation = served.generation.take().or(head.generation);
            served.provider = served.provider.take().or(head.provider);
        }
    }
}

/// Whether a frame shows a search the service ran itself, as each protocol
/// that offers one marks it: Anthropic, Responses, then Gemini.
fn shows_search(frame: &Value) -> bool {
    let is = |block: &Value, kind| block.get("type").and_then(Value::as_str) == Some(kind);
    let found = |at| frame.pointer(at);
    let call = |item| is(item, "web_search_call");
    found("/content_block").is_some_and(|block| is(block, "server_tool_use"))
        // A Responses backend may list its items only in the last frame.
        || found("/item").is_some_and(call)
        || (found("/response/output").and_then(Value::as_array))
            .is_some_and(|items| items.iter().any(call))
        || found("/usageMetadata/toolUsePromptTokenCount").is_some()
        || found("/candidates/0/groundingMetadata/webSearchQueries").is_some()
}

impl Frames {
    fn of(binds_thinking: bool) -> Self {
        Self {
            order: binds_thinking.then(Mutex::default),
            ..Self::default()
        }
    }

    fn served(&self) -> Served {
        self.served.lock_ignore_poison().clone()
    }

    /// How many of the reply's thoughts can be sent back; `None` for all.
    fn sendable(&self) -> Option<usize> {
        (self.order.as_ref()).and_then(|order| order.lock_ignore_poison().sendable())
    }
}

/// One streamed event of an assistant turn.
#[derive(Clone, Copy)]
pub enum Delta<'a> {
    Answer(&'a str),
    Think(&'a str),
    /// The attempt failed after it streamed output, so this usage was spent
    /// and never reported.
    Lost(Usage),
    /// The attempt whose deltas came before failed with this and is made again
    /// after a wait; deltas after it belong to the new attempt.
    Retry(&'a ProviderError),
}

impl Provider {
    /// Stream one assistant turn, admitting each attempt at submission.
    pub(crate) fn complete(
        &self,
        request: Request<'_>,
        on_delta: &mut impl FnMut(Delta<'_>),
        admit: &Admission,
        cancel: &Scope,
    ) -> Result<StepOut, ProviderError> {
        let engine = match &self.backend {
            Backend::Live(engine) => engine,
            Backend::Scripted(script) => {
                if cancel.is_cancelled() {
                    return Err(ProviderError::Cancelled);
                }
                admit(Submission::Model).map_err(ProviderError::Unavailable)?;
                return script.complete(on_delta);
            }
        };
        let selected = &self.selected;
        let model = self.model();
        let service = &self.account.service;
        let billing = service.billing;
        let adapter = service.model_protocol.adapter_for_model(model);
        let tools = tool_defs(
            adapter,
            service.hosted_search,
            request.tools,
            request.search,
        );
        let offered = digest(&tools);
        let mark = self.cache_mark(request.lasting);
        let options = complete_options(
            request.cache_key,
            adapter,
            service.routes,
            selected,
            mark.as_ref(),
        );
        let lasting = mark == Some(CacheControl::Ephemeral1h);

        engine.block_on(retry_with_backoff(cancel, on_delta, async |on_delta| {
            // Asked for each attempt: a key taken back while a retry waited is
            // not sent.
            let Some(credential) = self.account.credential() else {
                let unsent = format!(
                    "{} no longer has a credential, so nothing was sent: its key was \
                     cleared or its endpoint removed. Set a key again, or choose another \
                     model",
                    selected.label
                );
                return Err(ProviderError::Terminal(ServiceFailure::new(unsent)));
            };
            credential.check(service.name.as_str(), model)?;
            credential.prepare(cancel, admit).await?;
            // A whole target: genai resolves no key, address or adapter of its own.
            let (auth, secret) = credential.auth_data(&service.endpoint)?;
            let target = ServiceTarget {
                endpoint: Endpoint::from_owned(&*service.endpoint),
                auth,
                model: ModelIden::new(adapter, model),
            };
            let chat_request = manufacture(
                adapter,
                request.system,
                request.transcript,
                &tools,
                mark.as_ref(),
            )
            .into_request();
            let frames = Arc::new(Frames::of(self.binds_thinking()));
            let options = options.clone().with_raw_frame_sink_arc(frames.clone());
            let mut heard = false;
            let failed = |error: genai::Error| {
                // Of a failed response genai keeps only the message.
                let error = match frames.failed.get() {
                    Some(body) => genai::Error::ChatResponse {
                        model_iden: ModelIden::new(adapter, model),
                        body: body.clone(),
                    },
                    None => error,
                };
                let why = ProviderError::from_genai(&error, &selected.service, model, &secret);
                match (&credential.kind, &service.auth) {
                    (Kind::Keyless, Auth::Key(var)) => why.unkeyed(&selected.service, var),
                    _ => why,
                }
            };
            let attempt_result: Result<(StreamEnd, StopReason), ProviderError> = async {
                admit(Submission::Model).map_err(ProviderError::Unavailable)?;
                let (meter, admit) = (service.meter, Arc::clone(admit));
                let pool = Arc::clone(engine);
                credential.meter(meter, move |held| {
                    allowance::read(&pool, meter, held, &admit)
                });
                let mut response = tokio::select! {
                    biased;
                    () = wait_for_cancel(cancel) => {
                        return Err(ProviderError::Cancelled);
                    }
                    result = engine.chat().exec_chat_stream(
                        target,
                        chat_request,
                        Some(&options),
                    ) => result.map_err(failed)?,
                };
                loop {
                    let event = tokio::select! {
                        biased;
                        () = wait_for_cancel(cancel) => {
                            return Err(ProviderError::Cancelled);
                        }
                        event = response.stream.next() => match event {
                            Some(Ok(event)) => event,
                            Some(Err(error)) => return Err(failed(error)),
                            None => break,
                        }
                    };
                    match event {
                        ChatStreamEvent::Chunk(chunk) => {
                            heard |= !chunk.content.is_empty();
                            on_delta(Delta::Answer(&chunk.content));
                        }
                        // genai ends a stream broken off like a whole one, but for the reason.
                        ChatStreamEvent::End(mut end) => match end.captured_stop_reason.take() {
                            Some(reason) => return Ok((end, reason)),
                            None => break,
                        },
                        ChatStreamEvent::ReasoningChunk(chunk) => {
                            heard |= !chunk.content.is_empty();
                            on_delta(Delta::Think(&chunk.content));
                        }
                        ChatStreamEvent::ToolCallChunk(_) => heard = true,
                        ChatStreamEvent::ThoughtSignatureChunk(chunk) => {
                            heard |= !chunk.content.is_empty();
                        }
                        ChatStreamEvent::Start | ChatStreamEvent::Heartbeat => {}
                    }
                }
                Err(ProviderError::stream_ended_without_end(
                    &selected.service,
                    model,
                ))
            }
            .await;

            let served = frames.served();
            match attempt_result {
                Ok((end, reason)) => {
                    let mut step = step_out_from_end(model, end, reason, served, billing, lasting);
                    step.usage.searched = frames.searched.load(Ordering::Relaxed);
                    step.reply_author = Some(ReplyAuthor {
                        signer: credential.signer.clone(),
                        model: model.to_owned(),
                        tools: offered.clone(),
                        sendable: frames.sendable(),
                    });
                    Ok(step)
                }
                Err(error) => {
                    credential.settle(model, &error);
                    if heard {
                        on_delta(Delta::Lost(Usage::unreported(billing.metered())));
                    }
                    Err(error)
                }
            }
        }))
    }
}

fn step_out_from_end(
    model: &str,
    end: StreamEnd,
    stop_reason: StopReason,
    served: Served,
    billing: Billing,
    lasting: bool,
) -> StepOut {
    let usage = end.captured_usage.as_ref().map_or_else(
        || Usage::unreported(billing.metered()),
        |raw| usage_from(model, raw, billing, lasting),
    );
    let content = end.captured_content.unwrap_or_default();
    let reasoning = end
        .captured_reasoning_content
        .filter(|_| !content.contains_reasoning_content());
    let response_id = end.captured_response_id;
    StepOut {
        assistant_message: ChatMessage::assistant(content).with_reasoning_content(reasoning),
        usage,
        stop_reason,
        served: Served {
            generation: response_id.or(served.generation),
            ..served
        },
        reply_author: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, greet};
    use crate::provider::{Account, Pool};
    use genai::adapter::AdapterKind;
    use genai::chat::{ContentPart, MessageContent, ToolCall};
    use serde_json::json;

    fn frame(data: &str) -> RawFrameRef<'_> {
        RawFrameRef {
            index: 0,
            event: None,
            data,
            elapsed_us: 0,
        }
    }

    #[test]
    fn the_first_id_and_provider_seen_are_kept() {
        let ctx = FrameCtx {
            stream_id: 0,
            model_iden: ModelIden::new(AdapterKind::OpenAI, "m"),
        };
        let frames = Frames::default();
        for data in [
            r#"{"choices":[]}"#,
            r#"{"id":"gen-1","provider":"DeepInfra","choices":[]}"#,
            r#"{"id":"gen-2","provider":"Other"}"#,
            "[DONE]",
        ] {
            frames.on_frame(&ctx, frame(data));
        }
        let served = frames.served();
        assert_eq!(served.generation.as_deref(), Some("gen-1"));
        assert_eq!(served.provider.as_deref(), Some("DeepInfra"));
    }

    /// genai's error for it is a sentence without a code.
    #[test]
    fn a_failed_response_is_judged_by_its_own_error() {
        let engine = Pool::direct_for_test();
        let mut account = Account::built_in("openai");
        for (code, kind) in [
            ("context_length_exceeded", "context too long"),
            ("invalid_prompt", "api error"),
        ] {
            let peer = engine.block_on(Peer::start());
            account.service.endpoint = format!("{}/v1/", peer.url);
            let response = serde_json::json!({
                "id": "r", "model": "m", "status": "failed", "output": [],
                "error": {"code": code, "message": "it failed"},
            });
            let frame = serde_json::json!({"type": "response.failed", "response": response});
            peer.say(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            peer.say(&format!("event: response.failed\ndata: {frame}\n\n"));
            peer.hang_up();
            let failed = greet(&engine.keyed_for_test(&account, "key", "m"), &|| {});
            assert_eq!(failed.kind(), kind, "{failed:?}");
        }
    }

    /// genai hands each on as an answer, with the call that is in it.
    #[test]
    fn a_stream_that_gives_no_reason_for_its_end_is_no_answer() {
        let engine = Pool::direct_for_test();
        let gemini = json!({"candidates": [{"content": {"role": "model", "parts":
            [{"functionCall": {"name": "ral", "args": {"command": "pwd"}}}]}}]});
        let responses = json!({"type": "response.output_item.added", "output_index": 0,
            "item": {"type": "function_call", "call_id": "c", "name": "ral", "arguments": "{}"}});
        let completions = json!({"choices": [{"index": 0, "finish_reason": null, "delta":
            {"tool_calls": [{"index": 0, "id": "c", "function": {"name": "ral", "arguments": "{}"}}]}}]});
        let claude = [
            (
                "content_block_start",
                json!({"content_block": {"type": "tool_use", "id": "c", "name": "ral"}}),
            ),
            ("content_block_stop", json!({})),
            ("message_delta", json!({"delta": {"stop_reason": null}})),
            ("message_stop", json!({})),
        ];
        let claude = claude.map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"));
        for (service, model, frames) in [
            ("gemini", "gemini-3-pro", format!("data: {gemini}\n\n")),
            ("openai", "gpt-6", format!("data: {responses}\n\n")),
            (
                "deepseek",
                "deepseek-v4-pro",
                format!("data: {completions}\n\ndata: [DONE]\n\n"),
            ),
            ("anthropic", "claude-opus-5-6", claude.concat()),
        ] {
            let mut account = Account::built_in(service);
            let peer = engine.block_on(Peer::start());
            account.service.endpoint = format!("{}/v1/", peer.url);
            peer.say(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            peer.say(&frames);
            peer.hang_up();
            peer.reply(400, "{}");
            let failed = greet(&engine.keyed_for_test(&account, "key", model), &|| {});
            assert_eq!(
                failed.status(),
                Some(400),
                "{service} is asked again: {failed:?}"
            );
        }
    }

    /// Each protocol that offers a search, and a reply that only calls a tool.
    #[test]
    fn a_frame_shows_the_services_search_and_no_call_of_ours() {
        for (data, searched) in [
            (
                r#"{"content_block":{"type":"server_tool_use","name":"web_search"}}"#,
                true,
            ),
            (
                r#"{"content_block":{"type":"tool_use","name":"ral"}}"#,
                false,
            ),
            (
                r#"{"item":{"type":"web_search_call","status":"in_progress"}}"#,
                true,
            ),
            (r#"{"item":{"type":"function_call","name":"ral"}}"#, false),
            (
                r#"{"response":{"output":[{"type":"web_search_call"}]}}"#,
                true,
            ),
            (r#"{"response":{"output":[{"type":"message"}]}}"#, false),
            (
                r#"{"usageMetadata":{"toolUsePromptTokenCount":5858}}"#,
                true,
            ),
            (
                r#"{"candidates":[{"groundingMetadata":{"webSearchQueries":["q"]}}]}"#,
                true,
            ),
            (
                r#"{"candidates":[{"groundingMetadata":{}}],"usageMetadata":{}}"#,
                false,
            ),
        ] {
            let data = serde_json::from_str(data).unwrap();
            assert_eq!(shows_search(&data), searched, "{data}");
        }
    }

    fn step(end: StreamEnd, reason: StopReason) -> StepOut {
        step_out_from_end(
            "m",
            end,
            reason,
            Served::default(),
            Billing::FlatRate,
            false,
        )
    }

    /// The aggregate counts only where the parts carry no reasoning.
    #[test]
    fn a_step_keeps_structured_reasoning_and_else_the_aggregate() {
        let parts = |reasoning: &[&str]| {
            let thought = |text: &&str| ContentPart::ReasoningContent((*text).into());
            let thoughts = reasoning.iter().map(thought);
            let parts = thoughts.chain([ContentPart::Text("answer".into())]);
            MessageContent::from(parts.collect::<Vec<_>>())
        };
        for (structured, aggregate, kept) in [
            (&[][..], Some("think"), &["think"][..]),
            (&[], Some(""), &[""]),
            (&[], None, &[]),
            (&["same", "same"], Some("other"), &["same", "same"]),
        ] {
            let out = step(
                StreamEnd {
                    captured_content: Some(parts(structured)),
                    captured_reasoning_content: aggregate.map(str::to_owned),
                    ..Default::default()
                },
                StopReason::Completed("stop".into()),
            );
            let content = &out.assistant_message.content;
            let reasoning: Vec<_> = (content.iter())
                .filter_map(|part| match part {
                    ContentPart::ReasoningContent(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(reasoning, kept);
            assert_eq!(content.first_text(), Some("answer"));
        }
    }

    /// The case `scripted::Reply::cut` imitates: the cap
    /// lands with tool calls already captured, and both reach the agent.
    #[test]
    fn an_output_cap_keeps_its_stop_reason_and_its_tool_calls() {
        let out = step(
            StreamEnd {
                captured_content: Some(MessageContent::from(vec![ToolCall {
                    call_id: "call-1".into(),
                    fn_name: "ral".into(),
                    fn_arguments: serde_json::json!({ "command": "echo hi" }),
                    thought_signatures: None,
                }])),
                ..Default::default()
            },
            StopReason::MaxTokens("length".into()),
        );
        assert!(matches!(out.stop_reason, StopReason::MaxTokens(_)));
        let calls = out.assistant_message.content.tool_calls();
        assert!(matches!(calls.as_slice(), [call] if call.fn_name == "ral"));
    }
}
