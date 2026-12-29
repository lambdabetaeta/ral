//! A scripted model behind an HTTP endpoint, the `config.ral` that declares it, and a wait.

use ral_core::test_helper::eventually;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The model: `answers` turns a request's last message, and the count of requests before it, into
/// ral source for the agent to run, or into words where it begins with `SAY `.
pub(crate) struct Model {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Model {
    pub(crate) fn new(answers: impl Fn(&str, usize) -> String + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::<Mutex<Vec<String>>>::default();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let (kept, named) = (Arc::clone(&heard), Arc::clone(&asked));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let _ = answer(&stream.unwrap(), &answers, &kept, &named);
            }
        });
        Self { port, heard, asked }
    }

    /// Every request's last message, one after another.
    pub(crate) fn heard(&self) -> String {
        self.heard.lock().unwrap().join("\n")
    }

    /// The model that the latest turn asked for.
    pub(crate) fn asked(&self) -> Option<String> {
        self.asked.lock().unwrap().last().cloned()
    }
}

fn answer(
    stream: &TcpStream,
    answers: &impl Fn(&str, usize) -> String,
    kept: &Mutex<Vec<String>>,
    asked: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let (mut line, mut length) = (String::new(), 0);
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let (kind, reply) = if body.is_empty() {
        let models = json!({"object": "list", "data": [
            {"id": "scripted", "object": "model"},
            {"id": "second", "object": "model"},
        ]});
        ("application/json", models.to_string())
    } else {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let model = request["model"].as_str().unwrap().to_owned();
        asked.lock().unwrap().push(model);
        let events = turn(&request, answers, &mut kept.lock().unwrap());
        ("text/event-stream", events)
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )
}

/// The events of the turn that answers `request`.
fn turn(
    request: &Value,
    answers: &impl Fn(&str, usize) -> String,
    kept: &mut Vec<String>,
) -> String {
    let last = &request["messages"].as_array().unwrap().last().unwrap()["content"];
    let last = last
        .as_str()
        .map_or_else(|| last.to_string(), str::to_owned);
    assert!(kept.len() < 20, "the agent goes round in circles: {kept:?}");
    let command = answers(&last, kept.len());
    let call = json!({"command": command, "description": "x"}).to_string();
    let (delta, finish) = match command.strip_prefix("SAY ") {
        Some(words) => (json!({"role": "assistant", "content": words}), "stop"),
        None => (
            json!({"role": "assistant", "tool_calls": [{
                "index": 0, "id": format!("call{}", kept.len()), "type": "function",
                "function": {"name": "ral", "arguments": call},
            }]}),
            "tool_calls",
        ),
    };
    kept.push(last);
    let chunk = |delta: &Value, finish: Option<&str>| {
        let choice = json!([{"index": 0, "delta": delta, "finish_reason": finish}]);
        json!({"id": "x", "object": "chat.completion.chunk", "created": 1,
                   "model": "scripted", "choices": choice})
    };
    let (first, last) = (chunk(&delta, None), chunk(&json!({}), Some(finish)));
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}

/// Keep a fresh, empty price catalog in `state`, so that no binary under test fetches one.
pub(crate) fn keep_catalog(state: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let kept = json!({"endpoint": "https://openrouter.ai/api/v1/models",
                      "fetched_at": now.as_secs(), "models": []});
    for app in ["exarch", "synod"] {
        std::fs::create_dir_all(state.join(app)).unwrap();
        std::fs::write(state.join(app).join("catalog.json"), kept.to_string()).unwrap();
    }
}

/// Have the `config.ral` of `home` declare the model, and `run` as the place `there`.
pub(crate) fn declare(home: &Path, run: &[String], cwd: &str, model: &Model) {
    keep_catalog(&home.join(".local/state"));
    let config = home.join(".config/exarch");
    std::fs::create_dir_all(&config).unwrap();
    let run: Vec<String> = run.iter().map(|word| format!("#'{word}'#")).collect();
    let source = format!(
        "return [\n  providers: [fake: [endpoint: 'http://127.0.0.1:{}/v1/', protocol: \
         'completions']],\n  places: [there: [run: [{}], cwd: '{cwd}']],\n]\n",
        model.port,
        run.join(", ")
    );
    std::fs::write(config.join("config.ral"), source).unwrap();
}

/// Have `home` keep the endpoint `name`, at the model, as `/providers` does.
pub(crate) fn keep_endpoint(home: &Path, name: &str, model: &Model) {
    let port = model.port;
    let kept = format!(
        r#"[{{"map":2}},{{"key":"mcp"}},{{"list":0}},{{"key":"settings"}},{{"map":4}},{{"key":"agent-idle"}},{{"bare":"none"}},{{"key":"exarchate-idle"}},{{"bare":"none"}},{{"key":"places"}},{{"map":0}},{{"key":"providers"}},{{"map":1}},{{"key":"{name}"}},{{"map":2}},{{"key":"endpoint"}},{{"string":"http://127.0.0.1:{port}/v1/"}},{{"key":"protocol"}},{{"string":"completions"}}]"#
    );
    let state = home.join(".local/state/exarch");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("kept.json"), kept).unwrap();
}

pub(crate) fn soon<T>(what: &str, look: impl FnMut() -> Option<T>) -> T {
    eventually(Duration::from_secs(30), look).unwrap_or_else(|| panic!("no {what} in 30 s"))
}
