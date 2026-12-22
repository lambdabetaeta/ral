use super::*;
use crate::agent::outcome::Fault;
use crate::agent::{Admission, LaunchConfig, LaunchEngine, Prompt};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::host::Stage;
use crate::provider::{Billing, Bureau, Pool, Toolset};
use crate::record::recover;
use genai::chat::{ChatMessage, ContentPart};
use ral_core::own::OwnDir;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

// One wire fixture family exercises both completion content and retry evidence.
struct Sse {
    endpoint: String,
    stopped: Arc<AtomicBool>,
    server: Option<JoinHandle<Vec<Value>>>,
}

impl Sse {
    fn serve(replies: Vec<String>) -> Self {
        Self::before_first_reply(replies, || {})
    }

    fn before_first_reply(replies: Vec<String>, hook: impl FnOnce() + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut hook = Some(hook);
            for reply in replies {
                let deadline = Instant::now() + Duration::from_secs(20);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if stop.load(Ordering::Acquire) {
                                return requests;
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
                requests.push(read_request(&mut stream));
                if let Some(hook) = hook.take() {
                    hook();
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
            requests
        });
        Self {
            endpoint,
            stopped,
            server: Some(server),
        }
    }

    fn provider(&self, billing: Billing) -> Arc<Provider> {
        Arc::new(Pool::loopback_for_test(self.endpoint.clone(), billing))
    }

    fn finish(mut self) -> Vec<Value> {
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

fn event(name: &str, data: &Value) -> String {
    format!("event: {name}\ndata: {data}\n\n")
}

fn start(reported: bool) -> String {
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

fn thinking(index: usize, text: &str, signature: &str) -> String {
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

fn tool_block(index: usize, id: &str, arguments: &str) -> String {
    [
        tool_start(index, id),
        tool_delta(index, arguments),
        event("content_block_stop", &json!({"index":index})),
    ]
    .concat()
}

fn tool_end(reported: bool) -> String {
    let mut end = json!({"delta":{"stop_reason":"tool_use"}});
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
    ToolStart,
    Tool,
    Signature,
    Mixed,
    Heartbeat,
    Empty,
}

fn failed(content: FailedContent) -> String {
    let mut sse = start(false);
    match content {
        FailedContent::ToolStart => sse.push_str(&tool_start(0, "abandoned")),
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
        FailedContent::Empty => {
            sse.push_str(&thinking(0, "", ""));
            sse.push_str(&event(
                "content_block_start",
                &json!({"index":1,"content_block":{"type":"text","text":""}}),
            ));
            sse.push_str(&event(
                "content_block_delta",
                &json!({"index":1,"delta":{"type":"text_delta","text":""}}),
            ));
        }
    }
    sse.push_str(&event("error", &json!({"type":"error","error":{"type":"overloaded_error","code":503,"message":"fixture overload"}})));
    sse
}

fn config(run_dir: OwnDir) -> LaunchConfig {
    LaunchConfig {
        run_dir,
        returns: true,
        admission: Admission::Free,
        helper_idle: crate::host::HELPER_IDLE,
        tools: Toolset::offered(false),
        max_tokens: None,
        resume_on_reset: false,
        disk_warn_bytes: None,
        fuel: 0,
        search: false,
        bureau: Arc::new(Bureau::scripted([])),
        roles: crate::provider::roles::Roles::default(),
    }
}

fn engine(scratch: Arc<Scratch>) -> LaunchEngine {
    LaunchEngine::Identity {
        scratch,
        cwd: ral_core::host::cwd().unwrap(),
        grants: ral_core::authority::policy::GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    }
}

fn run_json(host: &Host, provider: &Provider, seed: PostId) -> Value {
    let mut out = Vec::new();
    let mut err = Vec::new();
    Headless::new(host.children()[0], &mut out, &mut err)
        .run(
            &host.port(),
            host.feed(),
            &SessionInfo {
                system_size: 0,
                system_files: &[],
                profile: "dangerous",
                extend: None,
                restrict_files: &[],
                cwd: &ral_core::host::cwd().unwrap(),
            },
            provider,
            host.run_dir(),
            seed,
            OutputFormat::Json,
        )
        .unwrap();
    let result: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(result["is_error"], false);
    assert_eq!(result["result"], "safe");
    result
}

fn replay_usage(run: &OwnDir) -> Usage {
    recover::scan(run.open(record::RECORD).unwrap(), run)
        .unwrap()
        .usage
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

fn assert_wire_pairs(request: &Value, expected: &[(&str, &str)]) {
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
    for pairs in [
        vec![("only once", "opaque+/=\n签名")],
        vec![("first", "signature-1"), ("second", "signature-2")],
        vec![("equal text", "signature-a"), ("equal text", "signature-b")],
    ] {
        let server = Sse::serve(vec![
            completed(&pairs, "value", "return $[40 + 2]", true),
            reply(true),
            reply(true),
        ]);
        let provider = server.provider(Billing::Metered);
        let run_dir = OwnDir::for_test("signed-stream").unwrap();
        let lock = RunLock::try_acquire(&run_dir).unwrap();
        let scratch = Arc::new(Scratch::found(EXARCH, &run_dir, lock).unwrap());
        let (host, staged) = Host::start(
            config((*run_dir).clone()),
            "system".into(),
            engine(scratch.clone()),
            provider.clone(),
            ral_core::protocol::RecordedGrants::default(),
            Some(Stage::Prompt("finish safely".into())),
        )
        .unwrap();
        let (id, seed) = staged[0];
        let json = run_json(&host, &provider, seed);
        let live = host.port().usage();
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
        let (lock, mut tree) = crate::locked_scan(&run_dir).unwrap().unwrap();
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
        let canonical_weight: usize = rendered
            .iter()
            .map(|message| serde_json::to_vec(message).unwrap().len())
            .sum();
        assert_eq!(resumed.history_bytes(), canonical_weight);
        let row = resumed
            .context_survey()
            .rows
            .into_iter()
            .find(|row| row.span.from() == 2)
            .unwrap();
        assert_eq!(
            row.bytes,
            rendered[1..3]
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap().len())
                .sum::<usize>()
        );

        let options = recover::ResumeOptions {
            now: crate::app::now_unix_ms(),
            headless: true,
            seed: Some((crate::record::SeedKind::Prompt, "finish safely".into())),
            resume_on_reset: false,
        };
        let admitted = crate::admit_resume(&mut tree, &options).unwrap();
        let scratch = Arc::new(Scratch::resumed(EXARCH, &run_dir, lock).unwrap());
        let (host, staged) = Host::resume(
            config((*run_dir).clone()),
            "system".into(),
            engine(scratch),
            &provider,
            tree,
            admitted,
            &options,
        )
        .unwrap();
        run_json(&host, &provider, staged[0].1);
        assert_eq!(host.end(), [] as [String; 0]);
        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_wire_pairs(&requests[1], &pairs);
        assert_wire_pairs(&requests[2], &pairs);
    }
}

#[test]
fn an_s1_failure_prevents_the_initial_or_retried_http_request() {
    for retry in [false, true] {
        let mut root = testkit::trunk(true);
        let recorder = root.seam().clone();
        let fail_s1 = |recorder: &crate::port::Emitter| {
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
        set_provider(&mut root, server.provider(Billing::Metered));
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

#[test]
fn admitted_call_ids_and_raw_input_diagnostics_reach_the_next_http_request() {
    let mut sse = start(true);
    for (index, id) in ["dup", "dup", "dup_1", "", "call_3"]
        .into_iter()
        .enumerate()
    {
        sse.push_str(&tool_block(index, id, "[]"));
    }
    sse.push_str(&tool_end(true));
    let server = Sse::serve(vec![
        sse,
        completed(&[], "dup", "exarch-agents `reply 'safe'", true),
    ]);
    let provider = server.provider(Billing::Metered);
    let mut root = testkit::trunk(true);
    set_provider(&mut root, provider.clone());
    let seed = stage(&root, "finish safely");
    let host = testkit::host(root);
    run_json(&host, &provider, seed);
    let records = record::read_records(&host.run_dir().path().join(record::RECORD)).unwrap();
    assert_eq!(host.end(), [] as [String; 0]);
    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    let parts: Vec<_> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .collect();
    let ids = ["dup", "dup_2", "dup_1", "call_4", "call_3"];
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
    use FailedContent::{Empty, Heartbeat, Mixed, Signature, Tool, ToolStart};
    for (failures, unknown) in [
        (vec![ToolStart], 1),
        (vec![Tool], 1),
        (vec![Signature], 1),
        (vec![Mixed], 1),
        (vec![Tool, Signature], 2),
        (vec![Heartbeat], 0),
        (vec![Empty], 0),
    ] {
        let mut replies: Vec<_> = failures.iter().copied().map(failed).collect();
        replies.push(completed(
            &[("done", "signed-success")],
            "reply",
            "exarch-agents `reply 'safe'",
            true,
        ));
        let server = Sse::serve(replies);
        let provider = server.provider(Billing::Metered);
        let mut root = testkit::trunk(true);
        set_provider(&mut root, provider.clone());
        let seed = stage(&root, "finish safely");
        let host = testkit::host(root);
        let result = run_json(&host, &provider, seed);
        let live = host.port().usage();
        assert_eq!(live.input, 16);
        assert_eq!(live.output, 3);
        assert_eq!(live.cache_creation, Some(2));
        assert_eq!(live.cache_read, Some(4));
        assert_eq!(live.unreported, unknown);
        assert_eq!(result["usage"]["unreported_turns"], unknown);
        assert_eq!(result["usage"]["input_tokens"], 16);
        assert_eq!(result["total_cost_usd"].is_null(), unknown > 0);
        assert_usage_eq(replay_usage(host.run_dir()), live);
        let records = record::read_records(&host.run_dir().path().join(record::RECORD)).unwrap();
        let usage: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Forensic(Forensic::UsageDelta { usage, .. }) => Some(*usage),
                _ => None,
            })
            .collect();
        assert_eq!(usage.len(), usize::try_from(unknown).unwrap() + 1);
        assert_eq!(
            usage.iter().filter(|usage| usage.unreported == 1).count(),
            usize::try_from(unknown).unwrap()
        );
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record, Record::Forensic(Forensic::Retried { .. })))
                .count(),
            failures.len()
        );
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(
                    record,
                    Record::Transcript(Transcript::AssistantMessage { message, .. })
                        if !message.content.tool_calls().is_empty()
                ))
                .count(),
            1
        );
        assert!(!records.iter().any(|record| matches!(record, Record::Display(Display::ToolCall { cmd, .. }) if cmd.contains("leaked"))));
        assert_eq!(host.end(), [] as [String; 0]);
        let requests = server.finish();
        assert_eq!(requests.len(), failures.len() + 1);
        assert!(
            requests
                .iter()
                .all(|request| !request["messages"].to_string().contains("abandoned"))
        );
    }
}

#[test]
fn successful_signed_tool_streams_account_only_the_end_report_or_its_absence() {
    for billing in [Billing::Metered, Billing::FlatRate] {
        for reported in [true, false] {
            let server = Sse::serve(vec![completed(
                &[("done", "signature")],
                "reply",
                "exarch-agents `reply 'safe'",
                reported,
            )]);
            let provider = server.provider(billing);
            let mut root = testkit::trunk(true);
            set_provider(&mut root, provider.clone());
            let seed = stage(&root, "finish safely");
            let host = testkit::host(root);
            let result = run_json(&host, &provider, seed);
            let live = host.port().usage();
            assert_eq!(live.unreported, u32::from(!reported));
            assert_eq!(live.unmetered, billing == Billing::FlatRate);
            assert_eq!(live.input, if reported { 16 } else { 0 });
            assert_eq!(result["usage"]["unreported_turns"], u32::from(!reported));
            assert_eq!(result["total_cost_usd"].is_null(), !reported);
            assert_usage_eq(replay_usage(host.run_dir()), live);
            let records =
                record::read_records(&host.run_dir().path().join(record::RECORD)).unwrap();
            assert_eq!(
                records
                    .iter()
                    .filter(|record| matches!(
                        record,
                        Record::Forensic(Forensic::UsageDelta { .. })
                    ))
                    .count(),
                1
            );
            assert_eq!(host.end(), [] as [String; 0]);
            assert_eq!(server.finish().len(), 1);
        }
    }
}

/// A redacted block reaches the log as a part that names its model.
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
    let provider = server.provider(Billing::Metered);
    let mut root = testkit::trunk(true);
    set_provider(&mut root, provider.clone());
    let seed = stage(&root, "finish safely");
    let id = root.id();
    let host = testkit::host(root);
    run_json(&host, &provider, seed);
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
