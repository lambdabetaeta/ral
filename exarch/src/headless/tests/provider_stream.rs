use super::*;
use crate::agent::outcome::Fault;
use crate::agent::{LaunchConfig, LaunchEngine, Prompt};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::host::Stage;
use crate::provider::{Billing, Delta, Pool, Prices, ProviderError, Toolset};
use crate::record::recover;
use genai::chat::{ChatMessage, ContentPart};
use ral_core::own::OwnDir;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

// One set of response fixtures exercises both completion content and retry evidence.
pub(super) struct Sse {
    endpoint: String,
    stopped: Arc<AtomicBool>,
    server: Option<JoinHandle<Vec<Value>>>,
}

impl Sse {
    fn serve(replies: Vec<String>) -> Self {
        Self::before_first_reply(replies, || {})
    }

    fn before_first_reply(replies: Vec<String>, hook: impl FnOnce() + Send + 'static) -> Self {
        let mut hook = Some(hook);
        let requests = replies.len();
        let mut replies = replies.into_iter();
        Self::answering(requests, move |_| {
            if let Some(hook) = hook.take() {
                hook();
            }
            (200, replies.next().expect("a reply for each request"))
        })
    }

    /// Answers `requests` requests, each with a status and a stream.
    pub(super) fn answering(
        requests: usize,
        mut answer: impl FnMut(&Value) -> (u16, String) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let server = std::thread::spawn(move || {
            let mut heard = Vec::new();
            for _ in 0..requests {
                let deadline = Instant::now() + Duration::from_secs(20);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if stop.load(Ordering::Acquire) {
                                return heard;
                            }
                            assert!(Instant::now() < deadline, "missing fixture request");
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => panic!("loopback accept: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(WAIT)).unwrap();
                stream.set_write_timeout(Some(WAIT)).unwrap();
                let request = read_request(&mut stream);
                let (status, reply) = answer(&request);
                heard.push(request);
                write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
            heard
        });
        Self {
            endpoint,
            stopped,
            server: Some(server),
        }
    }

    pub(super) fn provider(&self, billing: Billing) -> Arc<Provider> {
        Arc::new(Pool::loopback_for_test(self.endpoint.clone(), billing))
    }

    pub(super) fn finish(mut self) -> Vec<Value> {
        self.server.take().unwrap().join().unwrap()
    }

    fn finish_available(self) -> Vec<Value> {
        self.stopped.store(true, Ordering::Release);
        self.finish()
    }
}

impl Drop for Sse {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut buffer).unwrap();
        assert!(
            read > 0 && bytes.len() < 64 * 1024,
            "incomplete HTTP headers"
        );
        bytes.extend_from_slice(&buffer[..read]);
    };
    let headers = std::str::from_utf8(&bytes[..header_end]).unwrap();
    assert!(headers.starts_with("POST /v1/messages "), "{headers}");
    let length: usize = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .unwrap()
        .1
        .trim()
        .parse()
        .unwrap();
    assert!(length < 2 * 1024 * 1024);
    while bytes.len() < header_end + length {
        let read = stream.read(&mut buffer).unwrap();
        assert!(read > 0, "incomplete HTTP body");
        bytes.extend_from_slice(&buffer[..read]);
    }
    serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
}

pub(super) fn event(name: &str, data: &Value) -> String {
    format!("event: {name}\ndata: {data}\n\n")
}

pub(super) fn start(reported: bool) -> String {
    let mut message = json!({"id":"fixture", "role":"assistant", "content":[]});
    if reported {
        message["usage"] = json!({
            "input_tokens":10, "output_tokens":0,
            "cache_creation_input_tokens":2, "cache_read_input_tokens":4,
        });
    }
    event(
        "message_start",
        &json!({"type":"message_start", "message":message}),
    )
}

pub(super) fn thinking(index: usize, text: &str, signature: &str) -> String {
    [
        event(
            "content_block_start",
            &json!({"index":index,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        ),
        event(
            "content_block_delta",
            &json!({"index":index,"delta":{"type":"thinking_delta","thinking":text}}),
        ),
        event(
            "content_block_delta",
            &json!({"index":index,"delta":{"type":"signature_delta","signature":signature}}),
        ),
        event("content_block_stop", &json!({"index":index})),
    ]
    .concat()
}

fn tool_start(index: usize, id: &str) -> String {
    event(
        "content_block_start",
        &json!({"index":index,"content_block":{"type":"tool_use","id":id,"name":"ral","input":{}}}),
    )
}

fn tool_delta(index: usize, arguments: &str) -> String {
    event(
        "content_block_delta",
        &json!({"index":index,"delta":{"type":"input_json_delta","partial_json":arguments}}),
    )
}

fn completed(pairs: &[(&str, &str)], id: &str, command: &str, reported: bool) -> String {
    let mut sse = start(reported);
    for (index, (text, signature)) in pairs.iter().enumerate() {
        sse.push_str(&thinking(index, text, signature));
    }
    let arguments = json!({"command":command,"description":"fixture"}).to_string();
    sse.push_str(&tool_block(pairs.len(), id, &arguments));
    sse.push_str(&tool_end(reported));
    sse
}

pub(super) fn tool_block(index: usize, id: &str, arguments: &str) -> String {
    [
        tool_start(index, id),
        tool_delta(index, arguments),
        event("content_block_stop", &json!({"index":index})),
    ]
    .concat()
}

fn tool_end(reported: bool) -> String {
    end("tool_use", reported)
}

pub(super) fn end(stop: &str, reported: bool) -> String {
    let mut end = json!({"delta":{"stop_reason":stop}});
    if reported {
        end["usage"] = json!({"output_tokens":3});
    }
    [
        event("message_delta", &end),
        event("message_stop", &json!({"type":"message_stop"})),
    ]
    .concat()
}

fn reply(reported: bool) -> String {
    completed(&[], "reply", "exarch-agents `reply 'safe'", reported)
}

#[derive(Clone, Copy)]
enum FailedContent {
    Tool,
    Signature,
    Mixed,
    Heartbeat,
    Empty,
}

fn failed(content: FailedContent) -> String {
    let mut sse = match content {
        FailedContent::Heartbeat => String::new(),
        _ => start(false),
    };
    match content {
        FailedContent::Tool => {
            sse.push_str(&tool_start(0, "abandoned"));
            sse.push_str(&tool_delta(0, r#"{"command":"let leaked ="#));
        }
        FailedContent::Signature => sse.push_str(&thinking(0, "", "opaque-only")),
        FailedContent::Mixed => {
            sse.push_str(&thinking(0, "not answer prose", "opaque-one"));
            sse.push_str(&thinking(1, "more reasoning", "opaque-two"));
            sse.push_str(&tool_start(2, "abandoned"));
            sse.push_str(&tool_delta(2, "{"));
            sse.push_str(&tool_delta(2, r#""command":"#));
        }
        FailedContent::Heartbeat => {
            sse.push_str(": keepalive\n\n");
            sse.push_str(&event("ping", &json!({"type":"ping"})));
        }
        FailedContent::Empty => {}
    }
    sse.push_str(&event("error", &json!({"type":"error","error":{"type":"rate_limit_error","code":429,"retry_after":0,"message":"fixture limit"}})));
    sse
}

pub(super) fn config(run_dir: &OwnDir) -> LaunchConfig {
    LaunchConfig {
        returns: true,
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(run_dir)
    }
}

pub(super) fn run_json(host: &Host, seed: PostId) -> Value {
    let shown = run_frontend(host, seed, OutputFormat::Json);
    assert_eq!(shown.verdict, Ok(()));
    let result: Value = serde_json::from_str(&shown.out).unwrap();
    assert_eq!(result["is_error"], false);
    assert_eq!(result["result"], "safe");
    result
}

fn replay_usage(run: &OwnDir) -> Usage {
    recover::scan(run.open(record::RECORD).unwrap(), run)
        .unwrap()
        .replay
        .usage()
}

fn assert_usage_eq(left: Usage, right: Usage) {
    assert_eq!(
        serde_json::to_value(left).unwrap(),
        serde_json::to_value(right).unwrap()
    );
}

fn signed_parts(message: &ChatMessage) -> Vec<(&str, &str)> {
    let mut parts = message.content.iter();
    let mut pairs = Vec::new();
    while let Some(part) = parts.next() {
        match part {
            ContentPart::ThoughtSignature(signature) => {
                let Some(ContentPart::ReasoningContent(text)) = parts.next() else {
                    panic!("a signature must precede exactly its reasoning");
                };
                pairs.push((text.as_str(), signature.as_str()));
            }
            ContentPart::ReasoningContent(_) => panic!("extra aggregate reasoning"),
            _ => {}
        }
    }
    pairs
}

fn assert_request_pairs(request: &Value, expected: &[(&str, &str)]) {
    let messages = request["messages"].as_array().unwrap();
    let at = messages
        .iter()
        .position(|message| {
            message["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["id"] == "value"))
        })
        .expect("the signed assistant tool turn reaches the native adapter");
    let parts = messages[at]["content"].as_array().unwrap();
    assert_eq!(parts.len(), expected.len() + 1);
    for (part, (text, signature)) in parts.iter().zip(expected) {
        assert_eq!(part["type"], "thinking");
        assert_eq!(part["thinking"], *text);
        assert_eq!(part["signature"], *signature);
    }
    assert_eq!(parts.last().unwrap()["type"], "tool_use");
    let result = &messages[at + 1]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "value");
    let content = result["content"].as_str().unwrap();
    assert!(content.contains("VALUE:\n42\n"), "{content}");
    assert!(content.contains("EXIT: 0"), "{content}");
}

#[test]
fn signed_streams_survive_durable_admission_resume_and_native_continuation() {
    let pairs = [
        ("equal text", "signature-a"),
        ("equal text", "signature-b"),
        ("only once", "opaque+/=\n签名"),
    ];
    let server = Sse::serve(vec![
        completed(&pairs, "value", "return $[40 + 2]", true),
        reply(true),
        reply(true),
    ]);
    let provider = server.provider(Billing::Metered(Prices::Catalog));
    let run_dir = OwnDir::for_test("signed-stream").unwrap();
    let lock = RunLock::try_acquire(&run_dir).unwrap();
    let scratch = Arc::new(Scratch::start(EXARCH, &run_dir, lock).unwrap());
    let (host, staged) = Host::start(
        config(&run_dir),
        "system".into(),
        LaunchEngine::for_test(scratch.clone()),
        provider.clone(),
        ral_core::protocol::RecordedGrants::default(),
        Some(Stage::Prompt("finish safely".into())),
    )
    .unwrap();
    let (id, seed) = staged[0];
    let json = run_json(&host, seed);
    let live = host.directory().usage();
    assert_eq!(json["usage"]["unreported_turns"], 0);
    assert_eq!(live.unreported, 0);
    assert_eq!(live.input, 32);
    assert_eq!(live.output, 6);
    assert_usage_eq(replay_usage(&run_dir), live);
    assert_eq!(host.end(), [] as [String; 0]);
    drop(scratch);

    let records = record::read_records(&run_dir.path().join(record::RECORD)).unwrap();
    let canonical = records
        .iter()
        .find_map(|record| match record {
            Record::Transcript(Transcript::AssistantMessage { message, .. }) => {
                let calls = message.content.tool_calls();
                matches!(calls.as_slice(), [call] if call.call_id == "value").then_some(message)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(signed_parts(canonical), pairs);
    let (lock, mut tree) = crate::runs::locked_scan(&run_dir, std::time::Instant::now())
        .unwrap()
        .unwrap();
    let resumed = tree.replay.context(id).unwrap();
    let rendered = resumed.rendered();
    let stored = rendered
        .iter()
        .find(|message| !signed_parts(message).is_empty())
        .unwrap();
    assert_eq!(
        serde_json::to_value(stored).unwrap(),
        serde_json::to_value(canonical).unwrap()
    );
    let weight = |messages: &[ChatMessage]| -> usize {
        let bytes = messages.iter().map(|message| {
            let mut bare = message.clone();
            crate::provider::keep_thoughts(&mut bare, 0);
            serde_json::to_vec(&bare).unwrap().len()
        });
        bytes.sum()
    };
    let rows = resumed.rows();
    let row = rows.iter().find(|row| row.span.from() == 2).unwrap();
    assert_eq!(row.bytes, weight(&rendered[2..4]));

    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: true,
        seed: Some((crate::record::SeedKind::Prompt, "finish safely".into())),
        resume_on_reset: false,
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::runs::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(Scratch::resumed(EXARCH, &run_dir, lock).unwrap());
    let (host, staged) = Host::resume(
        config(&run_dir),
        "system, an hour later".into(),
        LaunchEngine::for_test(scratch),
        Some(&provider),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    run_json(&host, staged[0].1);
    assert_eq!(host.end(), [] as [String; 0]);
    let requests = server.finish();
    assert_eq!(requests.len(), 3);
    assert_request_pairs(&requests[1], &pairs);
    // A new prompt, so no thought was signed behind the resumed run's.
    assert_request_pairs(&requests[2], &[]);
}

#[test]
fn an_s1_failure_prevents_the_initial_or_retried_http_request() {
    for retry in [false, true] {
        let mut root = testkit::trunk(true);
        let recorder = root.emitter().clone();
        let fail_s1 = |recorder: &crate::agent_directory::Emitter| {
            recorder.before_sync(|| Err(io::Error::other("S1 fixture failure")));
        };
        let server = if retry {
            let recorder = recorder.clone();
            Sse::before_first_reply(vec![failed(FailedContent::Tool), reply(true)], move || {
                fail_s1(&recorder);
            })
        } else {
            Sse::serve(vec![reply(true)])
        };
        set_provider(
            &mut root,
            server.provider(Billing::Metered(Prices::Catalog)),
        );
        if !retry {
            fail_s1(&recorder);
        }
        let before = recorder.sync_count();
        let result = root.deliberate_with_prompt(
            &ral_core::process::SessionScope::default().child(),
            Prompt::human("certify before sending".into()),
        );
        assert!(
            matches!(result, Err(Fault::Unavailable(ref failure))
            if failure.to_string().contains("S1 fixture failure")),
            "{result:?}"
        );
        assert_eq!(recorder.sync_count() - before, 1 + u64::from(retry));
        assert_eq!(server.finish_available().len(), usize::from(retry));
        assert!(!root.address().is_live());
        let records = record::read_records(&root.run_dir().path().join(record::RECORD)).unwrap();
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, Record::Forensic(Forensic::TurnStarted { .. })))
                .count(),
            1
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, Record::Forensic(Forensic::Retried { .. })))
                .count(),
            usize::from(retry)
        );
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, Record::Transcript(Transcript::AssistantMessage { .. })))
        );
    }
}

/// One headless run's result, usage, record and requests.
struct Ran {
    result: Value,
    usage: Usage,
    records: Vec<Record>,
    requests: Vec<Value>,
}

fn run_over(replies: Vec<String>, billing: Billing) -> Ran {
    let server = Sse::serve(replies);
    let mut root = testkit::trunk(true);
    set_provider(&mut root, server.provider(billing));
    let seed = stage(&root, "finish safely");
    let host = testkit::host(root);
    let result = run_json(&host, seed);
    let usage = host.directory().usage();
    assert_usage_eq(replay_usage(host.run_dir()), usage);
    let records = record::read_records(&host.run_dir().path().join(record::RECORD)).unwrap();
    assert_eq!(host.end(), [] as [String; 0]);
    Ran {
        result,
        usage,
        records,
        requests: server.finish(),
    }
}

fn count(records: &[Record], wanted: impl Fn(&Record) -> bool) -> usize {
    records.iter().filter(|record| wanted(record)).count()
}

fn retried(record: &Record) -> bool {
    matches!(record, Record::Forensic(Forensic::Retried { .. }))
}

#[test]
fn admitted_call_ids_and_raw_input_diagnostics_reach_the_next_http_request() {
    let mut sse = start(true);
    for (index, id) in ["dup", "dup", "dup0", "", "0"].into_iter().enumerate() {
        sse.push_str(&tool_block(index, id, "[]"));
    }
    sse.push_str(&tool_end(true));
    let next = completed(&[], "dup", "exarch-agents `reply 'safe'", true);
    let Ran {
        records, requests, ..
    } = run_over(vec![sse, next], Billing::Metered(Prices::Catalog));
    assert_eq!(requests.len(), 2);
    let parts: Vec<_> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .collect();
    let ids = ["dup", "dup1", "dup0", "1", "0"];
    let uses: Vec<_> = parts
        .iter()
        .filter(|part| part["type"] == "tool_use")
        .collect();
    assert_eq!(uses.len(), ids.len());
    for (call, id) in uses.into_iter().zip(ids) {
        assert_eq!(call["id"], id);
        assert_eq!(call["input"], json!({}));
    }
    let results: Vec<_> = parts
        .iter()
        .filter(|part| part["type"] == "tool_result")
        .collect();
    assert_eq!(results.len(), ids.len());
    for (result, id) in results.into_iter().zip(ids) {
        assert_eq!(result["tool_use_id"], id);
        assert!(
            result["content"]
                .as_str()
                .unwrap()
                .contains("tool input is not a JSON object")
        );
    }
    let stored_calls: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::AssistantMessage { message, .. }) => {
                Some(message.content.tool_calls())
            }
            _ => None,
        })
        .filter(|calls| !calls.is_empty())
        .collect();
    let [first, second] = stored_calls.as_slice() else {
        panic!("two assistant call turns, got {stored_calls:?}");
    };
    assert_eq!(first.len(), ids.len());
    for (call, id) in first.iter().zip(ids) {
        assert_eq!(call.call_id, id);
        assert_eq!(call.fn_arguments, json!({}));
    }
    assert!(
        matches!(second.as_slice(), [call] if call.call_id == "dup"),
        "ids are scoped to one message"
    );
}

#[test]
fn retried_generated_streams_record_one_unknown_attempt_and_meter_it_once() {
    use FailedContent::{Empty, Heartbeat, Mixed, Signature, Tool};
    for (failures, unknown) in [
        (vec![Tool], 1),
        (vec![Mixed], 1),
        (vec![Tool, Signature], 2),
        (vec![Heartbeat], 0),
        (vec![Empty], 1),
    ] {
        let last = completed(
            &[("done", "signed-success")],
            "reply",
            "exarch-agents `reply 'safe'",
            true,
        );
        let replies = failures.iter().copied().map(failed).chain([last]);
        let ran = run_over(replies.collect(), Billing::Metered(Prices::Catalog));
        let usage = ran.usage;
        assert_eq!((usage.input, usage.output), (16, 3));
        assert_eq!((usage.cache_creation, usage.cache_read), (Some(2), Some(4)));
        assert_eq!(usage.unreported, unknown);
        assert_eq!(ran.result["usage"]["unreported_turns"], unknown);
        assert_eq!(ran.result["usage"]["input_tokens"], 16);
        let unreported = |record: &Record| match record {
            Record::Forensic(Forensic::UsageDelta { usage, .. }) => Some(usage.unreported),
            _ => None,
        };
        let deltas: Vec<_> = ran.records.iter().filter_map(unreported).collect();
        let unknown = usize::try_from(unknown).unwrap();
        assert_eq!(deltas, [vec![1; unknown], vec![0]].concat());
        assert_eq!(count(&ran.records, retried), 1, "the first failure alone");
        let called = |record: &Record| {
            matches!(record, Record::Transcript(Transcript::AssistantMessage { message, .. })
                if !message.content.tool_calls().is_empty())
        };
        assert_eq!(count(&ran.records, called), 1);
        let leaked = |record: &Record| matches!(record, Record::Display(ViewEvent::ToolCall { cmd, .. }) if cmd.contains("leaked"));
        assert_eq!(count(&ran.records, leaked), 0);
        assert_eq!(ran.requests.len(), failures.len() + 1);
        for request in &ran.requests {
            assert!(!request["messages"].to_string().contains("abandoned"));
        }
    }
}

/// Before any prose or after it, the request is made again, and nothing of the
/// broken answer is in the log or in the next request.
#[test]
fn a_service_overloaded_in_its_stream_is_asked_again() {
    let overloaded = event(
        "error",
        &json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
    );
    let prose = [
        event(
            "content_block_start",
            &json!({"index":0,"content_block":{"type":"text","text":""}}),
        ),
        event(
            "content_block_delta",
            &json!({"index":0,"delta":{"type":"text_delta","text":"the first half"}}),
        ),
    ]
    .concat();
    for said in ["", prose.as_str()] {
        let call = [
            tool_start(1, "abandoned"),
            tool_delta(1, r#"{"command":"let"#),
        ]
        .concat();
        let broken = [start(false), said.into(), call, overloaded.clone()].concat();
        let ran = run_over(vec![broken, reply(true)], Billing::FlatRate);
        assert_eq!(count(&ran.records, retried), 1);
        let [_, second] = ran.requests.as_slice() else {
            panic!("one request more");
        };
        let sent = second["messages"].to_string();
        assert!(!sent.contains("the first half"));
        assert!(!sent.contains("abandoned"));
        let called = |record: &Record| {
            matches!(record, Record::Transcript(Transcript::AssistantMessage { message, .. })
                if !message.content.tool_calls().is_empty())
        };
        assert_eq!(count(&ran.records, called), 1);
        assert!(!format!("{:?}", ran.records).contains("the first half"));
    }
}

/// No attempt follows to say so, but the output was generated and is billed.
#[test]
fn a_generated_attempt_that_ends_the_call_is_accounted() {
    let refusal = json!({"type":"error","error":{"code":400,"message":"fixture refusal"}});
    let reply = [
        start(false),
        thinking(0, "deliberating", "opaque"),
        event("error", &refusal),
    ]
    .concat();
    for cancel in [false, true] {
        let server = Sse::serve(vec![reply.clone()]);
        let scope = ral_core::process::SessionScope::default().child();
        let mut lost = Vec::new();
        let ended = server.provider(Billing::Metered(Prices::Catalog)).complete(
            crate::provider::Request {
                system: "system",
                transcript: &|_| vec![ChatMessage::user("think")],
                tools: Toolset::default(),
                search: false,
                lasting: false,
                cache_key: "test",
            },
            &mut |delta| match delta {
                Delta::Think(_) if cancel => {
                    scope.cancel(ral_core::process::CancelCause::Interrupted);
                }
                Delta::Spent(usage, _) => lost.push(usage.unreported),
                _ => {}
            },
            &(Arc::new(|_| Ok(())) as crate::provider::Admission),
            &scope,
        );
        let cancelled = matches!(ended, Err(ProviderError::Cancelled));
        assert!(ended.is_err() && cancelled == cancel);
        assert_eq!(lost, [1]);
        assert_eq!(server.finish().len(), 1);
    }
}

/// Anthropic's final `message_delta` sums the input over every reading the
/// search took, so the count is spent but sizes no request.
#[test]
fn a_reply_that_searched_is_billed_but_does_not_size_the_request() {
    let search = json!({"index":0,"content_block":
        {"type":"server_tool_use","id":"search","name":"web_search","input":{}}});
    let mut end = json!({"delta":{"stop_reason":"end_turn"}});
    end["usage"] = json!({"input_tokens":190_000, "output_tokens":3});
    let sse = [
        start(true),
        event("content_block_start", &search),
        event("content_block_stop", &json!({"index":0})),
        event("message_delta", &end),
        event("message_stop", &json!({"type":"message_stop"})),
    ]
    .concat();
    for (billing, dollars) in [
        (Billing::FlatRate, Some(0.0)),
        // A known price, and no table has the fee for the search.
        (Billing::Metered(Prices::DeepSeek), None),
    ] {
        let server = Sse::serve(vec![sse.clone()]);
        let mut spent = Vec::new();
        server
            .provider(billing)
            .of_model("deepseek-v4-pro")
            .complete(
                crate::provider::Request {
                    system: "system",
                    transcript: &|_| vec![ChatMessage::user("search")],
                    tools: Toolset::default(),
                    search: true,
                    lasting: false,
                    cache_key: "test",
                },
                &mut |delta| {
                    if let Delta::Spent(usage, _) = delta {
                        spent.push(usage);
                    }
                },
                &(Arc::new(|_| Ok(())) as crate::provider::Admission),
                &ral_core::process::SessionScope::default().child(),
            )
            .unwrap();
        server.finish();
        let [usage] = spent.as_slice() else {
            panic!("one attempt, got {spent:?}");
        };
        assert_eq!(usage.input, 190_000);
        assert_eq!(usage.measured_input(), None);
        assert_eq!(usage.exact_dollars(), dollars);
    }
}

#[test]
fn a_completed_stream_accounts_only_the_end_report_or_its_absence() {
    let stated = Billing::Metered(Prices::Stated);
    for (billing, reported, told, cost) in [
        // No catalog prices the fixture's model.
        (Billing::Metered(Prices::Catalog), true, "", Value::Null),
        (stated, true, r#","cost":0.25"#, json!(0.25)),
        (stated, true, "", Value::Null),
        (Billing::FlatRate, true, "", json!(0.0)),
        (Billing::FlatRate, false, "", Value::Null),
    ] {
        let output = r#""output_tokens":3"#;
        let sse = reply(reported).replace(output, &format!("{output}{told}"));
        let ran = run_over(vec![sse], billing);
        let unreported = u32::from(!reported);
        assert_eq!(ran.usage.unreported, unreported);
        assert_eq!(ran.usage.unmetered, billing == Billing::FlatRate);
        assert_eq!(ran.usage.input, if reported { 16 } else { 0 });
        assert_eq!(ran.result["usage"]["unreported_turns"], unreported);
        assert_eq!(ran.result["total_cost_usd"], cost);
        let delta = |r: &Record| matches!(r, Record::Forensic(Forensic::UsageDelta { .. }));
        assert_eq!(count(&ran.records, delta), 1);
        assert_eq!(ran.requests.len(), 1);
    }
}

#[test]
fn a_run_that_recorded_a_redacted_thinking_block_can_be_resumed() {
    let mut sse = start(true);
    sse.push_str(&event(
        "content_block_start",
        &json!({"index":0,"content_block":{"type":"redacted_thinking","data":"sealed"}}),
    ));
    sse.push_str(&event("content_block_stop", &json!({"index":0})));
    let arguments = json!({"command":"exarch-agents `reply 'safe'","description":"fixture"});
    sse.push_str(&tool_block(1, "reply", &arguments.to_string()));
    sse.push_str(&tool_end(true));
    let server = Sse::serve(vec![sse]);
    let mut root = testkit::trunk(true);
    set_provider(
        &mut root,
        server.provider(Billing::Metered(Prices::Catalog)),
    );
    let seed = stage(&root, "finish safely");
    let id = root.id();
    let host = testkit::host(root);
    run_json(&host, seed);
    let run = host.run_dir();
    let tree = recover::scan(run.open(record::RECORD).unwrap(), run).unwrap();
    let rendered = tree.replay.context(id).unwrap().rendered();
    let redacted = rendered
        .iter()
        .flat_map(|message| &message.content)
        .find_map(|part| part.as_custom())
        .expect("the redacted block is recorded");
    assert_eq!(redacted.typ(), Some("redacted_thinking"));
    assert_eq!(
        redacted.adapter_kind(),
        Some(genai::adapter::AdapterKind::Anthropic)
    );
    assert_eq!(host.end(), [] as [String; 0]);
}
