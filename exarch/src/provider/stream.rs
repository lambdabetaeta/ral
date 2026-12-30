//! Streaming turns and partial-response projection.

use super::allowance;
use super::credential::Kind;
use super::genai_request::{manufacture, tool_defs};
use super::identity::{Auth, is_claude};
use super::request::{Request, complete_options};
use super::retry::{retry_with_backoff, wait_for_cancel};
use super::thinking::Order;
use super::usage::{Usage, usage_from};
use super::{Admission, Backend, Provider, ProviderError, ReplyAuthor, Submission};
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
use serde_json::{Value, json};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

/// A service that has only kept the line open this long is given up.
const SILENCE: Duration = Duration::from_hours(1);

/// One streamed assistant response.
pub struct StepOut {
    pub assistant_message: ChatMessage,
    pub stop_reason: StopReason,
    /// The reply's label, signed thoughts or none; `None` only from a script.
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

/// Reads from response frames what genai's normalised events drop.
struct Frames(Mutex<Seen>);

/// What the raw frames of one attempt say beyond genai's events.
#[derive(Default)]
struct Seen {
    /// When the last frame came that is no error and no sign of life. Once
    /// there was one, the attempt may be billed.
    spoke: Option<Instant>,
    served: Served,
    searched: bool,
    failed: Option<Value>,
    order: Option<Order>,
    /// In dollars, where the service says so itself.
    cost: Option<f64>,
}

impl ChatFrameSink for Frames {
    fn on_frame(&self, _: &FrameCtx, frame: RawFrameRef<'_>) {
        // `[DONE]` is no JSON.
        if let Ok(data) = serde_json::from_str(frame.data) {
            self.seen().fold(frame.event, &data);
        }
    }
}

impl Seen {
    fn fold(&mut self, event: Option<&str>, frame: &Value) {
        let kind = frame.get("type").and_then(Value::as_str).or(event);
        let error = matches!(kind, Some("error" | "response.failed"))
            || frame.get("error").is_some_and(|error| !error.is_null());
        if !error && !matches!(kind, Some("ping" | "keepalive")) {
            self.spoke = Some(Instant::now());
        }
        self.searched |= shows_search(frame);
        if kind == Some("response.failed")
            && let Some(error) = frame.pointer("/response/error")
        {
            self.failed.get_or_insert_with(|| error.clone());
        }
        if let Some(reason) = (frame.pointer("/promptFeedback/blockReason")).and_then(Value::as_str)
        {
            let message = format!("the service blocked the prompt: {reason}");
            (self.failed).get_or_insert_with(|| json!({"error": {"message": message}}));
        }
        let head = Served::deserialize(frame).unwrap_or_default();
        self.served.generation = self.served.generation.take().or(head.generation);
        self.served.provider = self.served.provider.take().or(head.provider);
        if let Some(usage) = frame.get("usage").filter(|usage| usage.is_object()) {
            self.cost = usage["cost"].as_f64().filter(|_| usage["is_byok"] != true);
        }
        if let Some(order) = &mut self.order {
            order.frame(frame);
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
    fn of(model: &str) -> Self {
        Self(Mutex::new(Seen {
            order: is_claude(model).then(Order::default),
            ..Seen::default()
        }))
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock_ignore_poison()
    }

    /// Returns once [`SILENCE`] has passed since the service last spoke, or
    /// since `began` where it has not.
    async fn silence(&self, began: Instant) {
        let end = || self.seen().spoke.unwrap_or(began) + SILENCE;
        while Instant::now() < end() {
            tokio::time::sleep_until(end()).await;
        }
    }
}

/// One streamed event of an assistant turn.
#[derive(Clone, Copy)]
pub enum Delta<'a> {
    Answer(&'a str),
    Think(&'a str),
    /// What an attempt used, once as it ends, and who answered it.
    Spent(Usage, &'a Served),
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
                // Rendered all the same: the caller weighs what is rendered.
                (request.transcript)(&self.reader(request.tools, request.search));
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
            let mut reader = self.reader(request.tools, request.search);
            // The account may hold another credential by now; this one is sent.
            reader.label.signer.clone_from(&credential.signer);
            let chat_request = manufacture(
                adapter,
                request.system,
                (request.transcript)(&reader),
                &tools,
                mark.as_ref(),
            );
            let frames = Arc::new(Frames::of(model));
            let options = options.clone().with_raw_frame_sink_arc(frames.clone());
            let failed = |error: genai::Error| {
                let why = ProviderError::from_genai(&error, &selected.service, model, &secret);
                match (&credential.kind, &service.auth) {
                    (Kind::Keyless, Auth::Key(var)) => why.unkeyed(&selected.service, var),
                    _ => why,
                }
            };
            let mut attempt_result: Result<(StreamEnd, StopReason), ProviderError> = async {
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
                let mut silence = pin!(frames.silence(Instant::now()));
                loop {
                    let event = tokio::select! {
                        biased;
                        () = wait_for_cancel(cancel) => {
                            return Err(ProviderError::Cancelled);
                        }
                        // Before the stream's arm, which heartbeats can keep ready.
                        () = &mut silence => {
                            return Err(ProviderError::silent(&selected.service, model));
                        }
                        event = response.stream.next() => match event {
                            Some(Ok(event)) => event,
                            Some(Err(error)) => return Err(failed(error)),
                            None => break,
                        }
                    };
                    match event {
                        ChatStreamEvent::Chunk(chunk) => on_delta(Delta::Answer(&chunk.content)),
                        // genai ends a stream broken off like a whole one, but for the reason.
                        ChatStreamEvent::End(mut end) => match end.captured_stop_reason.take() {
                            Some(reason) => return Ok((end, reason)),
                            None => break,
                        },
                        ChatStreamEvent::ReasoningChunk(chunk) => {
                            on_delta(Delta::Think(&chunk.content));
                        }
                        ChatStreamEvent::ToolCallChunk(_)
                        | ChatStreamEvent::ThoughtSignatureChunk(_)
                        | ChatStreamEvent::Start
                        | ChatStreamEvent::Heartbeat => {}
                    }
                }
                Err(ProviderError::stream_ended_without_end(
                    &selected.service,
                    model,
                ))
            }
            .await;

            let mut seen = std::mem::take(&mut *frames.seen());
            // Of a failed response genai keeps only the message, if that.
            if let Some(body) = seen.failed
                && !matches!(attempt_result, Err(ProviderError::Cancelled))
            {
                let model_iden = ModelIden::new(adapter, model);
                attempt_result = Err(failed(genai::Error::ChatResponse { model_iden, body }));
            }
            let unreported = Usage::unreported(billing.metered());
            let used = match &mut attempt_result {
                Ok((end, _)) => {
                    let id = end.captured_response_id.take();
                    seen.served.generation = id.or_else(|| seen.served.generation.take());
                    let counts = (end.captured_usage.as_ref()).filter(|raw| {
                        raw.prompt_tokens.is_some() && raw.completion_tokens.is_some()
                    });
                    Some(counts.map_or(unreported, |raw| {
                        usage_from(model, raw, billing, lasting, seen.searched, seen.cost)
                    }))
                }
                Err(error) => {
                    credential.settle(model, error);
                    seen.spoke.map(|_| unreported)
                }
            };
            if let Some(usage) = used {
                on_delta(Delta::Spent(usage, &seen.served));
            }
            attempt_result.map(|(end, stop_reason)| StepOut {
                assistant_message: message_of(end),
                stop_reason,
                reply_author: Some(ReplyAuthor {
                    sendable: seen.order.as_ref().and_then(Order::sendable),
                    ..reader.label
                }),
            })
        }))
    }
}

fn message_of(end: StreamEnd) -> ChatMessage {
    let content = end.captured_content.unwrap_or_default();
    let reasoning = end
        .captured_reasoning_content
        .filter(|_| !content.contains_reasoning_content());
    ChatMessage::assistant(content).with_reasoning_content(reasoning)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, greet};
    use crate::provider::{Account, Pool};
    use genai::adapter::AdapterKind;
    use genai::chat::{ContentPart, MessageContent};
    use serde_json::json;

    fn frame(data: &str) -> RawFrameRef<'_> {
        RawFrameRef {
            index: 0,
            event: None,
            data,
            elapsed_us: 0,
        }
    }

    fn ctx() -> FrameCtx {
        FrameCtx {
            stream_id: 0,
            model_iden: ModelIden::new(AdapterKind::OpenAI, "m"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silence_ends_an_hour_after_the_last_word() {
        let frames = Frames::of("m");
        let began = Instant::now();
        let say = async |after, data: &str| {
            tokio::time::sleep(Duration::from_mins(after)).await;
            frames.on_frame(&ctx(), frame(data));
        };
        tokio::join!(frames.silence(began), async {
            say(50, r#"{"type":"content_block_delta"}"#).await;
            say(50, r#"{"type":"ping"}"#).await;
            let ping = RawFrameRef {
                event: Some("ping"),
                ..frame("{}")
            };
            frames.on_frame(&ctx(), ping);
        });
        assert_eq!(began.elapsed().as_secs(), 110 * 60);
    }

    #[test]
    fn the_first_id_and_provider_seen_are_kept() {
        let frames = Frames::of("m");
        for data in [
            r#"{"choices":[]}"#,
            r#"{"id":"gen-1","provider":"DeepInfra","choices":[]}"#,
            r#"{"id":"gen-2","provider":"Other"}"#,
            "[DONE]",
        ] {
            frames.on_frame(&ctx(), frame(data));
        }
        let served = frames.seen().served.clone();
        assert_eq!(served.generation.as_deref(), Some("gen-1"));
        assert_eq!(served.provider.as_deref(), Some("DeepInfra"));
    }

    /// genai's error for it is a sentence without a code.
    #[test]
    fn a_failed_response_is_judged_by_its_own_error() {
        let engine = Pool::direct_for_test();
        let failed = |code| {
            let response = json!({"id": "r", "model": "m", "status": "failed", "output": [],
                "error": {"code": code, "message": "it failed"}});
            json!({"type": "response.failed", "response": response})
        };
        let blocked = json!({"promptFeedback": {"blockReason": "SAFETY"}});
        for (service, model, data, kind, said) in [
            (
                "openai",
                "m",
                failed("context_length_exceeded"),
                "context too long",
                "",
            ),
            (
                "openai",
                "m",
                failed("invalid_prompt"),
                "api error",
                "it failed",
            ),
            ("gemini", "gemini-3-pro", blocked, "api error", "SAFETY"),
        ] {
            let mut account = Account::built_in(service);
            let peer = engine.block_on(Peer::start());
            account.service.endpoint = format!("{}/v1/", peer.url);
            peer.say(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            let event = data["type"].as_str();
            let event = event.map_or_else(String::new, |name| format!("event: {name}\n"));
            peer.say(&format!("{event}data: {data}\n\n"));
            peer.hang_up();
            let failed = greet(&engine.keyed_for_test(&account, "key", model), &|| {});
            assert_eq!(failed.kind(), kind, "{failed:?}");
            assert!(failed.summary().contains(said), "{failed:?}");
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

    /// The aggregate counts only where the parts carry no reasoning.
    #[test]
    fn a_message_keeps_structured_reasoning_and_else_the_aggregate() {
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
            let content = message_of(StreamEnd {
                captured_content: Some(parts(structured)),
                captured_reasoning_content: aggregate.map(str::to_owned),
                ..Default::default()
            })
            .content;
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
}
