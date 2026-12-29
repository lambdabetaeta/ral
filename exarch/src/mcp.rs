//! A client of MCP servers, for one revision of the protocol.
//!
//! Nothing is kept between two calls: each lists first, and is then sent once.

mod address;
mod marks;
mod reply;

pub(crate) use address::Address;
pub(crate) use reply::{Answer, Listing, Polled};

use crate::failure::McpFailure;
use crate::provider::credential::Secret;
use crate::provider::{EXECUTOR, tls, wait_for_cancel};
use ral_core::data::FOValue;
use ral_core::data::json::{self, write::JsonDialect};
use ral_core::process::{CancelCause, Scope};
use reply::{MOST_EVENTS, Offer, Page, Refused, read, said};
use reqwest::Request;
use reqwest::header::{ACCEPT, HeaderMap};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

const REVISION: &str = "2026-07-28";
const EVENTS: &str = "io.modelcontextprotocol/events";
const REPLY: usize = 16 << 20;
/// For all pages of a listing together: it is kept many times over, tool by tool.
const LISTING: usize = 4 << 20;

static NEXT_ID: AtomicI64 = AtomicI64::new(1);
/// The token for the server at an address, or why it is not to be called. It may stop to ask
/// the person.
pub(crate) type McpToken =
    Arc<dyn Fn(&Address) -> Result<Option<Secret>, McpFailure> + Send + Sync>;

/// The servers that the agents are told of now.
pub(crate) type McpServers = Arc<dyn Fn() -> BTreeSet<Address> + Send + Sync>;

/// A server, what it is asked with, and the scope of the asking.
pub(crate) struct Server<'a> {
    address: &'a Address,
    token: Option<Secret>,
    client: reqwest::Client,
    within: Scope,
}

impl<'a> Server<'a> {
    /// The server at `address`, its token read from the vault by `token`.
    pub(crate) fn at(
        address: &'a Address,
        token: &McpToken,
        within: &Scope,
    ) -> Result<Self, McpFailure> {
        let mut server = Self {
            address,
            token: None,
            client: tls::client(address.is_here()),
            within: within.clone(),
        };
        let (saved, address) = (Arc::clone(token), address.clone());
        let read = EXECUTOR.spawn_blocking(move || saved(&address));
        let read = async { read.await.expect("the vault is read") };
        server.token = server.wait(read).map_err(McpFailure::unrun)?;
        Ok(server)
    }

    /// `work`, dropped when the scope ends, which closes its connection.
    fn wait<T>(&self, work: impl Future<Output = Result<T, McpFailure>>) -> Result<T, McpFailure> {
        EXECUTOR.block_on(async {
            tokio::select! {
                biased;
                () = wait_for_cancel(&self.within) => Err(McpFailure::Unsure(
                    match self.within.cause() {
                        Some(CancelCause::TimedOut) => "the time allowed ran out",
                        _ => "stopped",
                    }
                    .into(),
                )),
                done = work => done,
            }
        })
    }

    /// What the server offers.
    pub(crate) fn list(&self) -> Result<Listing, McpFailure> {
        let listed = async {
            let mut left = LISTING;
            let has = self.discover(&mut left).await?;
            let mut listing = Listing::default();
            for (kind, held, offered) in [
                ("tool", &has["tools"], &mut listing.tools),
                ("event", &has["extensions"][EVENTS], &mut listing.events),
            ] {
                if held.is_null() {
                    continue;
                }
                for one in self.listed(kind, &mut left).await? {
                    match marks::headers(&one.input, &Value::Null) {
                        Ok(_) => offered.push(one),
                        Err(why) => listing.refused.push(Refused {
                            name: one.name,
                            why,
                        }),
                    }
                }
            }
            Ok(listing)
        };
        self.wait(listed).map_err(McpFailure::unrun)
    }

    /// The server's `capabilities`.
    async fn discover(&self, left: &mut usize) -> Result<Value, McpFailure> {
        let request = self.request("server/discover", json!({}), HeaderMap::new())?;
        let result = self.ask(request, left).await?;
        Ok(read::<Value>(&result)?["capabilities"].clone())
    }

    /// Every page of the tools or the events.
    async fn listed(&self, kind: &str, left: &mut usize) -> Result<Vec<Offer>, McpFailure> {
        let (mut all, mut params) = (Vec::new(), json!({}));
        for _ in 0..100 {
            let request = self.request(&format!("{kind}s/list"), params, HeaderMap::new())?;
            let page: Page = read(&self.ask(request, left).await?)?;
            all.extend(page.tools);
            let Some(cursor) = page.next_cursor else {
                return Ok(all);
            };
            params = json!({"cursor": cursor});
        }
        Err(McpFailure::Unrun(
            "the listing goes on after a hundred pages".into(),
        ))
    }

    /// The arguments and the headers of a request that names a tool or an event, which is listed
    /// first.
    async fn named(
        &self,
        kind: &str,
        name: &str,
        arguments: &FOValue,
    ) -> Result<(Value, HeaderMap), McpFailure> {
        if !matches!(arguments, FOValue::Map { .. }) {
            return Err(McpFailure::Unrun(format!(
                "the arguments are a record or a map (`[:]` for none), not {}",
                arguments.shape()
            )));
        }
        let compact = serde_json::ser::CompactFormatter;
        let arguments = json::write(arguments, compact, JsonDialect::Conventional);
        let arguments = serde_json::from_str(&arguments)
            .map_err(|why| McpFailure::Unrun(format!("the arguments cannot be sent: {why}")))?;
        let listed = self.listed(kind, &mut { LISTING }).await?;
        let found = listed.iter().find(|one| one.name == name);
        let found = found.ok_or_else(|| {
            format!("the server has no {kind} of that name: `mcp-list` names those it has")
        });
        let mut headers = found
            .and_then(|found| marks::headers(&found.input, &arguments))
            .map_err(|why| McpFailure::Refused(format!("'{name}' is not sent: {why}")))?;
        headers.insert("mcp-name", marks::spelled(name));
        Ok((arguments, headers))
    }

    /// The call of `tool`, found in the listing and ready for [`Self::send`].
    pub(crate) fn prepare(&self, tool: &str, arguments: &FOValue) -> Result<Request, McpFailure> {
        let named = self.named("tool", tool, arguments);
        let (arguments, headers) = self.wait(named).map_err(McpFailure::unrun)?;
        let params = json!({"name": tool, "arguments": arguments});
        self.request("tools/call", params, headers)
    }

    /// The events of a type since `cursor`; without one, a cursor for now. A server is asked
    /// first whether it has events at all only where there is none.
    pub(crate) fn poll(
        &self,
        event: &str,
        arguments: &FOValue,
        cursor: Option<&str>,
    ) -> Result<Polled, McpFailure> {
        let refused = |why: &str| Err(McpFailure::Refused(why.into()));
        let look = async {
            if cursor.is_none()
                && self.discover(&mut { LISTING }).await?["extensions"][EVENTS].is_null()
            {
                return refused("the server offers no events: there is nothing to listen for");
            }
            let (arguments, headers) = self.named("event", event, arguments).await?;
            let params = json!({
                "name": event, "arguments": arguments, "cursor": cursor,
                "maxEvents": MOST_EVENTS,
            });
            let request = self.request("events/poll", params, headers)?;
            let result = self.ask(request, &mut { REPLY }).await?;
            match serde_json::from_str::<Polled>(&result) {
                Err(why) => refused(&format!(
                    "its events cannot be listened for: {}",
                    said(&why.to_string())
                )),
                Ok(polled) if polled.cursor.len() > 4 << 10 => {
                    refused("the server sent a cursor over 4 KiB")
                }
                Ok(polled) if !polled.events.is_empty() && Some(&*polled.cursor) == cursor => {
                    refused("the server sent events, but its cursor stays where it was")
                }
                Ok(polled) => Ok(polled),
            }
        };
        self.wait(look).map_err(McpFailure::unrun)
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
            "io.modelcontextprotocol/clientCapabilities": {"extensions": {EVENTS: {}}},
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

        /// The answer to `server/discover`.
        fn has(&self, capabilities: &str) {
            self.result(&format!(r#"{{"capabilities":{capabilities}}}"#));
        }

        fn polled(&self, event: &str, cursor: Option<&str>) -> Result<Polled, McpFailure> {
            self.server()?.poll(event, &region("eu".to_owned()), cursor)
        }

        fn asked(&mut self) -> Request {
            EXECUTOR.block_on(self.peer.request())
        }

        fn server(&self) -> Result<Server<'_>, McpFailure> {
            let within = self.stop.child_for(self.time);
            Server::at(&self.address, &self.token, &within)
        }

        fn list(&self) -> Result<Listing, McpFailure> {
            self.server()?.list()
        }

        fn call(&self, tool: &str, region: impl Datum) -> Result<Answer, McpFailure> {
            let server = self.server()?;
            server.send(server.prepare(tool, &self::region(region))?)
        }
    }

    fn region(region: impl Datum) -> FOValue {
        record_map(vec![("region".into(), region.encode())])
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
            (429, error(-32602), "no tool ran", "limits how often"),
            (400, error(-32022), "no tool ran", r#"{"supported":["x"]}"#),
            (
                401,
                "<html>".into(),
                "no tool ran",
                "a person saves a token with `exarch login",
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
        trial.has(r#"{"tools":{}}"#);
        trial.result(&format!(r#"{{"tools":[{TOOL},{bad}],"nextCursor":""}}"#));
        trial.result(&format!(r#"{{"tools":[{other}],"nextCursor":null}}"#));
        let Listing { tools, refused, .. } = trial.list().unwrap();
        let names = [&*tools[0].name, &tools[1].name, &refused[0].name];
        assert_eq!(names, ["t", "o", "bad"]);
        assert_eq!(tools[1].output.as_deref(), Some(r#"{"a" : 1}"#));
        assert!(trial.asked().body.contains("server/discover"));
        assert!(!trial.asked().body.contains("cursor"));
        assert!(trial.asked().body.contains(r#""cursor":"""#));
        trial.has(r#"{"tools":{}}"#);
        for _ in 0..100 {
            trial.result(r#"{"tools":[],"nextCursor":"n"}"#);
        }
        assert!(matches!(trial.list(), Err(McpFailure::Unrun(_))));
        assert_eq!(trial.peer.waiting(), 101);
    }

    const EVENT: &str = r#"{"name":"e","inputSchema":{"properties":{"region":{"type":"string","x-mcp-header":"Region"}}},"payloadSchema":{}}"#;

    #[test]
    fn a_listing_asks_for_what_the_server_says_it_has() {
        let mut trial = Trial::new();
        let bad = r#"{"name":"bad","inputSchema":{"items":{"x-mcp-header":"X"}}}"#;
        let events = format!(r#"{{"extensions":{{"{EVENTS}":{{}}}}"#);
        trial.has(&format!(r#"{events},"tools":{{}}}}"#));
        trial.result(&format!(r#"{{"tools":[{bad}]}}"#));
        trial.result(&format!(r#"{{"events":[{EVENT}]}}"#));
        let listing = trial.list().unwrap();
        assert_eq!(listing.events[0].output.as_deref(), Some("{}"));
        assert_eq!(listing.events.len(), 1);
        let refused: Vec<_> = listing.refused.iter().map(|one| &*one.name).collect();
        assert_eq!(refused, ["bad"]);
        for method in ["server/discover", "tools/list", "events/list"] {
            assert!(
                trial
                    .asked()
                    .head
                    .contains(&format!("mcp-method: {method}\r"))
            );
        }
        trial.has(&format!("{events}}}"));
        trial.result(r#"{"events":[]}"#);
        assert!(trial.list().unwrap().tools.is_empty());
        trial.has("{}");
        assert!(trial.list().unwrap().events.is_empty());
        trial.result("[]");
        assert!(trial.list().unwrap().events.is_empty());
        assert_eq!(trial.peer.waiting(), 4);
    }

    #[test]
    fn a_poll_is_sent_as_the_protocol_says() {
        let mut trial = Trial::new();
        let has = format!(r#"{{"extensions":{{"{EVENTS}":{{}}}}}}"#);
        let listed = format!(r#"{{"events":[{EVENT}]}}"#);
        trial.has(&has);
        trial.result(&listed);
        trial.result(r#"{"events":[],"cursor":"c0"}"#);
        let now = trial.polled("e", None).unwrap();
        assert_eq!((&*now.cursor, now.next_poll_ms), ("c0", 0));
        assert!(!now.truncated && !now.has_more && now.events.is_empty());
        trial.result(&listed);
        trial.result(
            r#"{"events":[{"eventId":"1"}],"cursor":"c1","truncated":true,"hasMore":true,"nextPollMs":5}"#,
        );
        let next = trial.polled("e", Some("c0")).unwrap();
        assert_eq!(next.events, [r#"{"eventId":"1"}"#]);
        assert!(next.truncated && next.has_more && next.next_poll_ms == 5);
        let asked = [
            ("server/discover", None),
            ("events/list", None),
            ("events/poll", Some(Value::Null)),
            ("events/list", None),
            ("events/poll", Some(json!("c0"))),
        ];
        for (method, cursor) in asked {
            let Request { head, body } = trial.asked();
            assert!(head.contains(&format!("mcp-method: {method}\r")), "{head}");
            let mut body: Value = serde_json::from_str(&body).unwrap();
            let params = body["params"].as_object_mut().unwrap();
            let meta = params.remove("_meta").unwrap();
            let capabilities = &meta["io.modelcontextprotocol/clientCapabilities"];
            assert!(capabilities["extensions"][EVENTS].is_object());
            let Some(cursor) = cursor else { continue };
            for line in ["mcp-name: e\r", "mcp-param-region: eu\r"] {
                assert!(head.contains(line), "{line}: {head}");
            }
            let sent = json!({
                "name": "e", "arguments": {"region": "eu"}, "cursor": cursor, "maxEvents": 10,
            });
            assert_eq!(body["params"], sent);
        }
    }

    #[test]
    fn a_poll_says_whether_it_is_refused_for_good() {
        let refused = |told: Result<Polled, McpFailure>, for_good: bool| {
            let told = told.unwrap_err();
            let right = match told {
                McpFailure::Refused(_) => for_good,
                McpFailure::Unrun(_) => !for_good,
                _ => false,
            };
            assert!(right, "{for_good}: {told}");
        };
        let trial = Trial::new();
        trial.has(r#"{"tools":{}}"#);
        refused(trial.polled("e", None), true);
        let marked = EVENT.replace(r#""type":"string""#, r#""type":"boolean""#);
        for (event, name) in [(EVENT, "f"), (&*marked, "f")] {
            trial.result(&format!(r#"{{"events":[{event}]}}"#));
            refused(trial.polled(name, Some("c")), true);
        }
        trial.result(&format!(r#"{{"events":[{EVENT}]}}"#));
        let number = trial
            .server()
            .unwrap()
            .poll("e", &region(vec![1_i64]), Some("c"));
        refused(number, true);
        let many = ["{}"; 11].join(",");
        let long = "c".repeat(4097);
        let eleven = format!(r#"{{"events":[{many}],"cursor":"c"}}"#);
        let uncopied = serde_json::from_str::<Polled>(&eleven).unwrap_err();
        assert!(uncopied.to_string().contains("more than ten"));
        for reply in [
            eleven,
            r#"{"events":[],"cursor":null}"#.into(),
            r#"{"events":[]}"#.into(),
            format!(r#"{{"events":[],"cursor":"{long}"}}"#),
        ] {
            trial.result(&format!(r#"{{"events":[{EVENT}]}}"#));
            trial.result(&reply);
            refused(trial.polled("e", Some("c")), true);
        }
        let error = |code: i64| format!(r#"{{"error":{{"code":{code},"message":"no"}}}}"#);
        for (status, body, for_good) in [
            (200, error(-32023), true),
            (200, error(-32024), true),
            (200, error(-32026), true),
            (400, error(-32602), true),
            (403, error(-32000), true),
            (401, "no".into(), true),
            (403, "no".into(), true),
            (503, "busy".into(), false),
            (404, "gone".into(), false),
            (429, "slow".into(), false),
            (429, error(-32600), false),
            (200, error(-32025), false),
            (403, error(-32025), false),
            (400, error(-32020), false),
        ] {
            trial.peer.reply(status, &body);
            refused(trial.polled("e", Some("c")), for_good);
        }
        for (header, for_good) in [("Retry-After: 60", false), ("X-Other: 60", true)] {
            trial.peer.say(&format!(
                "HTTP/1.1 403 Fixture\r\n{header}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow"
            ));
            trial.peer.hang_up();
            refused(trial.polled("e", Some("c")), for_good);
        }
        let mut gone = Trial::new();
        gone.address = "http://127.0.0.1:1/mcp".parse().unwrap();
        refused(gone.polled("e", Some("c")), false);
    }

    #[test]
    fn an_odd_wish_for_a_wait_does_not_spoil_a_poll() {
        let deep = format!("{}{}", "[".repeat(1_000), "]".repeat(1_000));
        for (wish, wait) in [
            ("null", 0),
            ("5000", 5_000),
            ("5000.7", 5_000),
            ("1e99", u64::MAX),
            ("-1", 0),
            ("\"5\"", 0),
            (&deep, 0),
        ] {
            let reply = format!(r#"{{"events":[],"cursor":"c","nextPollMs":{wish}}}"#);
            let polled: Polled = serde_json::from_str(&reply).unwrap();
            assert_eq!(polled.next_poll_ms, wait, "{wish}");
        }
    }

    #[test]
    fn events_whose_cursor_stays_would_come_for_ever() {
        for (events, stands) in [("", true), ("1", false)] {
            let trial = Trial::new();
            trial.result(&format!(r#"{{"events":[{EVENT}]}}"#));
            trial.result(&format!(r#"{{"events":[{events}],"cursor":"c"}}"#));
            assert_eq!(trial.polled("e", Some("c")).is_ok(), stands);
        }
    }

    #[test]
    fn an_event_is_one_line_however_it_is_written() {
        let trial = Trial::new();
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let events = [
            "\"a\u{2028}b\u{85}c\"".to_owned(),
            "{\r\n \"a\": 1\n}".to_owned(),
            deep,
            format!("\"{}\"", "é".repeat(2_500)),
        ];
        trial.result(&format!(r#"{{"events":[{EVENT}]}}"#));
        let events = events.join(",");
        trial.result(&format!(r#"{{"events":[{events}],"cursor":"c1"}}"#));
        let [odd, pretty, deep, long] = &trial.polled("e", Some("c")).unwrap().events[..] else {
            panic!("four events");
        };
        assert_eq!(odd, "\"a b c\"");
        assert_eq!(pretty, "{   \"a\": 1 }");
        assert!(deep.starts_with("[[") && deep.contains("[cut"));
        assert!(long.len() < 4200 && long.ends_with(']'), "{long}");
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
        trial.has(r#"{"tools":{}}"#);
        trial.offer();
        trial.token = Arc::new(|_| Ok(None));
        trial.stop = SessionScope::default();
        assert_eq!(trial.list().unwrap().tools.len(), 1);
    }
}
