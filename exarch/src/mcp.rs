//! A client of MCP servers, for one revision of the protocol.
//!
//! Nothing is kept between two calls: each lists first, and is then sent once.

mod address;
mod marks;
mod reply;

pub(crate) use address::Address;
pub(crate) use reply::{Answer, Listing};

use crate::failure::McpFailure;
use crate::provider::credential::Secret;
use crate::provider::{EXECUTOR, tls, wait_for_cancel};
use ral_core::data::FOValue;
use ral_core::data::json::{self, write::JsonDialect};
use ral_core::process::Scope;
use reply::{Page, Refused, read};
use reqwest::Request;
use reqwest::header::{ACCEPT, HeaderMap};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

const REVISION: &str = "2026-07-28";
const REPLY: usize = 16 << 20;
/// For all pages of a listing together: it is kept many times over, tool by tool.
const LISTING: usize = 4 << 20;

static NEXT_ID: AtomicI64 = AtomicI64::new(1);
/// The token for the server at an address, or why it is not to be called. It may stop to ask
/// the person.
pub(crate) type McpToken = Arc<dyn Fn(&Address) -> Result<Option<Secret>, String> + Send + Sync>;

/// A server, what it is asked with, and until when.
pub(crate) struct Server<'a> {
    address: &'a Address,
    token: Option<Secret>,
    client: reqwest::Client,
    stop: &'a Scope,
    until: Instant,
}

impl<'a> Server<'a> {
    /// The server at `address`, its token read from the vault by `token`.
    pub(crate) fn at(
        address: &'a Address,
        token: &McpToken,
        stop: &'a Scope,
        until: Instant,
    ) -> Result<Self, McpFailure> {
        let mut server = Self {
            address,
            token: None,
            client: tls::client(address.is_here()),
            stop,
            until,
        };
        let (saved, address) = (Arc::clone(token), address.clone());
        let read = EXECUTOR.spawn_blocking(move || saved(&address));
        let read = async {
            read.await
                .expect("the vault is read")
                .map_err(McpFailure::Unrun)
        };
        server.token = server.wait(read).map_err(McpFailure::unrun)?;
        Ok(server)
    }

    /// `work`, dropped at a Stop or at the deadline, which closes its connection.
    fn wait<T>(&self, work: impl Future<Output = Result<T, McpFailure>>) -> Result<T, McpFailure> {
        EXECUTOR.block_on(async {
            tokio::select! {
                biased;
                () = wait_for_cancel(self.stop) => Err(McpFailure::Unsure("stopped".into())),
                () = tokio::time::sleep_until(self.until.into()) => {
                    Err(McpFailure::Unsure("the time allowed ran out".into()))
                }
                done = work => done,
            }
        })
    }

    /// The tools that the server offers.
    pub(crate) fn list(&self) -> Result<Listing, McpFailure> {
        let listed = async {
            let (mut tools, mut refused, mut left) = (Vec::new(), Vec::new(), LISTING);
            let mut params = json!({});
            for _ in 0..100 {
                let request = self.request("tools/list", params, HeaderMap::new())?;
                let result = self.ask(request, &mut left).await?;
                let page: Page = read(&result)?;
                for tool in page.tools {
                    match marks::headers(&tool.input, &Value::Null) {
                        Ok(_) => tools.push(tool),
                        Err(why) => refused.push(Refused {
                            name: tool.name,
                            why,
                        }),
                    }
                }
                let Some(cursor) = page.next_cursor else {
                    return Ok(Listing { tools, refused });
                };
                params = json!({"cursor": cursor});
            }
            Err(McpFailure::Unrun(
                "the listing goes on after a hundred pages".into(),
            ))
        };
        self.wait(listed).map_err(McpFailure::unrun)
    }

    /// The call of `tool`, found in the listing and ready for [`Self::send`].
    pub(crate) fn prepare(&self, tool: &str, arguments: &FOValue) -> Result<Request, McpFailure> {
        if !matches!(arguments, FOValue::Map { .. }) {
            return Err(McpFailure::Unrun(format!(
                "a tool's arguments are a record or a map (`[:]` for none), not {}",
                arguments.shape()
            )));
        }
        let compact = serde_json::ser::CompactFormatter;
        let arguments = json::write(arguments, compact, JsonDialect::Conventional);
        let arguments: Value = serde_json::from_str(&arguments)
            .map_err(|why| McpFailure::Unrun(format!("the arguments cannot be sent: {why}")))?;
        let Listing { tools, refused } = self.list()?;
        let offered = tools.iter().find(|offered| offered.name == tool);
        let schema = offered.map(|offered| &offered.input).ok_or_else(|| {
            let refused = refused.iter().find(|refused| refused.name == tool);
            refused.map_or_else(
                || "the server has no tool of that name: `mcp-list` names those it has".into(),
                |refused| format!("this tool cannot be called: {}", refused.why),
            )
        });
        let mut headers = schema
            .and_then(|schema| marks::headers(schema, &arguments))
            .map_err(McpFailure::Unrun)?;
        headers.insert("mcp-name", marks::spelled(tool));
        let params = json!({"name": tool, "arguments": arguments});
        self.request("tools/call", params, headers)
    }

    /// Send a prepared call. It is consumed, so it is sent once.
    pub(crate) fn send(&self, call: Request) -> Result<Answer, McpFailure> {
        let result = self.wait(self.ask(call, &mut { REPLY }))?;
        reply::answer(&result)
    }

    fn request(
        &self,
        method: &str,
        mut params: Value,
        headers: HeaderMap,
    ) -> Result<Request, McpFailure> {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": REVISION,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {
                "name": "exarch",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let mut post = (self.client.post(self.address.url().clone()))
            .headers(headers)
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", REVISION)
            .header("Mcp-Method", method)
            .json(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        if let Some(token) = &self.token {
            post = post.bearer_auth(token.expose());
        }
        post.build().map_err(|why| {
            McpFailure::Unrun(format!("no request can be made: {}", self.worded(&why)))
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, Request};
    use ral_core::data::datum::{Datum, record_map};
    use ral_core::process::{RootCause, SessionScope};
    use std::time::Duration;

    const TOKEN: &str = "secret+token/0123456789";
    const TOOL: &str = r#"{"name":"t","inputSchema":{"properties":{"region":{"type":"string","x-mcp-header":"Region"}}}}"#;

    /// A stand-in, and what bounds the requests to it.
    struct Trial {
        peer: Peer,
        address: Address,
        token: McpToken,
        stop: SessionScope,
        time: Duration,
    }

    impl Trial {
        fn new() -> Self {
            let peer = EXECUTOR.block_on(Peer::start());
            Self {
                address: format!("{}/mcp", peer.url).parse().unwrap(),
                peer,
                token: Arc::new(|_| Ok(Some(TOKEN.into()))),
                stop: SessionScope::default(),
                time: Duration::from_secs(20),
            }
        }

        fn result(&self, result: &str) {
            let id = r#""jsonrpc":"2.0","id":1"#;
            self.peer
                .reply(200, &format!(r#"{{{id},"result":{result}}}"#));
        }

        fn offer(&self) {
            self.result(&format!(r#"{{"tools":[{TOOL}]}}"#));
        }

        fn asked(&mut self) -> Request {
            EXECUTOR.block_on(self.peer.request())
        }

        fn server(&self) -> Result<Server<'_>, McpFailure> {
            let until = Instant::now() + self.time;
            Server::at(&self.address, &self.token, &self.stop, until)
        }

        fn list(&self) -> Result<Listing, McpFailure> {
            self.server()?.list()
        }

        fn call(&self, tool: &str, region: impl Datum) -> Result<Answer, McpFailure> {
            let arguments = record_map(vec![("region".into(), region.encode())]);
            let server = self.server()?;
            server.send(server.prepare(tool, &arguments)?)
        }
    }

    fn eu() -> String {
        "Eü".into()
    }

    #[test]
    fn a_call_is_sent_as_the_protocol_says_and_its_answer_read_as_written() {
        let mut trial = Trial::new();
        trial.offer();
        // Of a depth that no stack bears.
        let deep = format!("{}1e400{}", "[ ".repeat(10_000), "]".repeat(10_000));
        let odd = r#"{"type":"audio","data":"!"}"#;
        let content = r#"{"type":"text","text":""},{"type":"text","text":"one"},{"type":"image","data":"aGk=","mimeType":"image/png"},
            {"type":"resource","resource":{"uri":"u","blob":"aGk="}}"#;
        trial.result(&format!(
            r#"{{"content":[{content},{odd},{deep}],"structuredContent":{deep}}}"#
        ));
        let Answer { text, json, data } = trial.call("t", eu()).unwrap();
        assert!(json == deep && text == format!("\none\n{odd}\n{deep}"));
        let [(png, a), (octets, b)] = [&data[0], &data[1]].map(|blob| (&*blob.mime, &*blob.bytes));
        assert_eq!((png, octets), ("image/png", "application/octet-stream"));
        assert!(a == b"hi" && b == b"hi");
        for (method, calls) in [("tools/list", false), ("tools/call", true)] {
            let Request { head, body } = trial.asked();
            for line in [
                "post /mcp http/1.1",
                "content-type: application/json",
                "accept: application/json, text/event-stream",
                "mcp-protocol-version: 2026-07-28",
                &format!("mcp-method: {method}"),
                &format!("authorization: bearer {TOKEN}"),
            ] {
                assert!(head.split("\r\n").any(|l| l == line), "{line}: {head}");
            }
            for line in ["mcp-name: t\r", "mcp-param-region: =?base64?rco8?=\r"] {
                assert_eq!(head.contains(line), calls, "{line}: {head}");
            }
            let mut body: Value = serde_json::from_str(&body).unwrap();
            let meta = body["params"]["_meta"].take();
            assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], REVISION);
            assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
            let params = if calls {
                json!({"_meta": null, "name": "t", "arguments": {"region": "Eü"}})
            } else {
                json!({"_meta": null})
            };
            let id = &body["id"];
            let whole = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            assert_eq!(body, whole);
        }
    }

    #[test]
    fn an_event_stream_is_read_until_the_reply_and_no_further() {
        let trial = Trial::new();
        let head = "HTTP/1.1 200 OK\r\nContent-Type: Text/Event-Stream; charset=utf-8\r\n\r\n";
        trial.offer();
        // It stays open.
        trial.peer.say(&format!(
            "{head}: hello\r\n\r\ndata:\n\nevent: message\r\ndata: {}\r\n\r\ndata: {}\ndata:{}\r\n\r\n",
            r#"{"jsonrpc":"2.0","method":"notifications/progress"}"#,
            r#"{"jsonrpc":"2.0","id":0,"#,
            r#""result":{"content":[],"structuredContent":null}}"#,
        ));
        trial.peer.stay();
        assert_eq!(trial.call("t", eu()).unwrap().json, "null");
        trial.offer();
        trial.peer.say(&format!("{head}data: {{}}\n\n"));
        trial.peer.hang_up();
        let cut = trial.call("t", eu()).unwrap_err();
        assert!(matches!(cut, McpFailure::Unsure(_)), "{cut}");
    }

    #[test]
    fn each_failure_says_whether_the_tool_may_have_run() {
        let error = |code: i64| {
            format!(r#"{{"error":{{"code":{code},"message":"no","data":{{"supported":["x"]}}}}}}"#)
        };
        let result = |result: &str| format!(r#"{{"result":{result}}}"#);
        let half = r#"{"content":[{"type":"text","text":"half"}],"isError":true}"#;
        let long = "é\\n".repeat(20_000);
        let long = format!(r#"{{"content":[{{"type":"text","text":"{long}"}}],"isError":true}}"#);
        for (status, body, end, says) in [
            (200, error(-32602), "no tool ran", "no"),
            (400, error(-32022), "no tool ran", r#"{"supported":["x"]}"#),
            (
                401,
                "<html>".into(),
                "no tool ran",
                "exarch sends no token over http",
            ),
            (404, "gone".into(), "no tool ran", "2026-07-28"),
            (500, "oh".into(), "repeat it", "oh"),
            (200, error(-32603), "repeat it", "no"),
            (409, error(-32603), "repeat it", "no"),
            (403, error(-32603), "no tool ran", "no"),
            (200, "<html>".into(), "repeat it", "2026-07-28"),
            (200, result("{}"), "repeat it", "content"),
            (422, result(half), "half", "half"),
            (
                200,
                result(r#"{"resultType":"ask"}"#),
                "repeat it",
                "`\"ask\"`",
            ),
            (200, result(r#"{"content":7}"#), "repeat it", "protocol"),
            (200, "0,".repeat(9 << 20), "repeat it", "16 MiB"),
            (200, result(&long), "\n", "é\né"),
        ] {
            let trial = Trial::new();
            trial.offer();
            trial.peer.reply(status, &body);
            let told = trial.call("t", eu()).unwrap_err().to_string();
            assert!(
                told.contains(says) && told.ends_with(end),
                "{status}: {told}"
            );
            assert!(told.len() <= 16 << 10);
        }
    }

    #[test]
    fn what_cannot_be_called_is_not_and_a_lost_call_is_sent_once() {
        let mut trial = Trial::new();
        assert!(
            trial
                .server()
                .unwrap()
                .prepare("t", &FOValue::Unit)
                .is_err()
        );
        assert_eq!(trial.peer.waiting(), 0);
        for (tool, region) in [("u", FOValue::Unit), ("t", record_map(vec![]))] {
            trial.offer();
            assert!(trial.call(tool, region).is_err());
            trial.asked();
            assert_eq!(trial.peer.waiting(), 0);
        }
        trial.offer();
        trial.peer.hang_up();
        let lost = trial.call("t", eu()).unwrap_err();
        assert!(matches!(lost, McpFailure::Unsure(_)), "{lost}");
        assert_eq!(trial.peer.waiting(), 2);
    }

    #[test]
    fn a_listing_takes_every_page_and_ends() {
        let mut trial = Trial::new();
        let bad = r#"{"name":"bad","inputSchema":{"items":{"x-mcp-header":"X"}}}"#;
        let other = r#"{"name":"o","inputSchema":{},"outputSchema": {"a" : 1}}"#;
        trial.result(&format!(r#"{{"tools":[{TOOL},{bad}],"nextCursor":""}}"#));
        trial.result(&format!(r#"{{"tools":[{other}],"nextCursor":null}}"#));
        let Listing { tools, refused } = trial.list().unwrap();
        let names = [&*tools[0].name, &tools[1].name, &refused[0].name];
        assert_eq!(names, ["t", "o", "bad"]);
        assert_eq!(tools[1].output.as_deref(), Some(r#"{"a" : 1}"#));
        assert!(!trial.asked().body.contains("cursor"));
        assert!(trial.asked().body.contains(r#""cursor":"""#));
        for _ in 0..100 {
            trial.result(r#"{"tools":[],"nextCursor":"n"}"#);
        }
        assert!(matches!(trial.list(), Err(McpFailure::Unrun(_))));
        assert_eq!(trial.peer.waiting(), 100);
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (first, other) = (Trial::new(), Trial::new());
        let to = &other.peer.url;
        first.peer.say(&format!(
            "HTTP/1.1 307 Moved\r\nLocation: {to}/mcp\r\nContent-Length: 0\r\n\r\n"
        ));
        let told = first.list().unwrap_err().to_string();
        assert!(told.contains("follows no redirect"), "{told}");
        assert_eq!(other.peer.waiting(), 0);
    }

    #[test]
    fn a_stop_and_a_deadline_close_the_connection_and_leave_a_vault_that_hangs() {
        let mut trial = Trial::new();
        trial.time = Duration::from_millis(300);
        trial.offer();
        trial.peer.stay();
        let late = trial.call("t", eu());
        assert!(matches!(late, Err(McpFailure::Unsure(_))));
        trial.time = Duration::from_secs(20);
        trial.peer.stay();
        let stopped = std::thread::scope(|threads| {
            threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                trial.stop.cancel(RootCause::Cancelled);
            });
            trial.list()
        });
        assert!(matches!(stopped, Err(McpFailure::Unrun(_))));
        trial.token = Arc::new(|_| {
            loop {
                std::thread::park();
            }
        });
        assert!(trial.list().is_err());
        // Taken only once both connections were closed.
        trial.offer();
        trial.token = Arc::new(|_| Ok(None));
        trial.stop = SessionScope::default();
        assert_eq!(trial.list().unwrap().tools.len(), 1);
    }
}
