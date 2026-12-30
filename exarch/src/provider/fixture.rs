//! A sign-in's token and a local HTTP peer, shared by this crate's tests.

use super::identity::Login;
use super::oauth::{Grant, OAuthToken};
use super::{Delta, EXECUTOR, Provider, ProviderError, Toolset, unrecorded};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use genai::chat::ChatMessage;
use ral_core::process::SessionScope;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// An expired sign-in, with access token `at` and refresh token `rt`.
pub(crate) fn token(login: Login, issued: &str, email: Option<&str>) -> OAuthToken {
    OAuthToken {
        access_token: "at".into(),
        refresh_token: "rt".into(),
        issued: issued.into(),
        email: email.map(str::to_owned),
        expires_at: 0,
        grant: match login {
            Login::Chatgpt => Grant::Chatgpt {
                id_token: "id".into(),
                client_id: "client".into(),
            },
            Login::Codex => Grant::Codex {
                account_id: "backend".into(),
                workspace: None,
                plan: None,
            },
            Login::Grok => Grant::Grok,
        },
    }
}

pub(crate) fn jwt(claims: &serde_json::Value) -> String {
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("e30.{payload}.signature")
}

pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// What `provider` is refused with when it is sent its own signer; `on_retry` runs
/// before each retry.
pub(crate) fn greet(provider: &Provider, on_retry: &dyn Fn()) -> ProviderError {
    let request = super::Request {
        system: "system",
        transcript: &|reader| vec![ChatMessage::user(reader.label.signer.as_str())],
        tools: Toolset::default(),
        search: false,
        lasting: true,
        cache_key: "test",
    };
    let mut on_delta = |delta: Delta<'_>| {
        if matches!(delta, Delta::Retry(_)) {
            on_retry();
        }
    };
    let cancel = SessionScope::default().child();
    let answer = provider.complete(request, &mut on_delta, &unrecorded(), &cancel);
    answer.err().expect("the peer refuses")
}

pub(crate) struct Request {
    /// In lower case.
    pub head: String,
    pub body: String,
}

impl Request {
    async fn read(stream: &mut TcpStream) -> Option<Self> {
        let mut text = String::new();
        loop {
            let mut chunk = [0; 4096];
            let n = stream.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
            text.push_str(std::str::from_utf8(&chunk[..n]).unwrap());
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let head = head.to_ascii_lowercase();
                let length = (head.lines())
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map_or(0, |length| length.parse().unwrap());
                if body.len() >= length {
                    let body = body.to_owned();
                    return Some(Self { head, body });
                }
            }
        }
    }

    pub fn form(&self) -> BTreeMap<String, String> {
        let url = format!("http://fixture/?{}", self.body);
        let url = reqwest::Url::parse(&url).unwrap();
        url.query_pairs().into_owned().collect()
    }
}

/// A port that refuses, and that nobody else can take while the socket is held.
pub(crate) fn deaf() -> (TcpSocket, std::net::SocketAddr) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let address = socket.local_addr().unwrap();
    (socket, address)
}

/// An HTTP server that hands the test each request, and answers what it is
/// told to, before or after the request arrives.
pub(crate) struct Peer {
    pub url: String,
    requests: UnboundedReceiver<Request>,
    /// Text for the connection being served; `None` closes it.
    said: UnboundedSender<Option<String>>,
    task: tokio::task::JoinHandle<Option<()>>,
}

impl Peer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (heard, requests) = mpsc::unbounded_channel();
        let (said, mut saying) = mpsc::unbounded_channel::<Option<String>>();
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                heard.send(Request::read(&mut stream).await?).ok()?;
                while let Some(text) = saying.recv().await? {
                    if text.is_empty() {
                        while stream.read(&mut [0]).await.is_ok_and(|n| n > 0) {}
                        break;
                    }
                    let _ = stream.write_all(text.as_bytes()).await;
                }
            }
        });
        Self {
            url,
            requests,
            said,
            task,
        }
    }

    pub async fn replying<const N: usize>(replies: [(u16, serde_json::Value); N]) -> Self {
        let peer = Self::start().await;
        for (status, body) in replies {
            peer.reply(status, &body.to_string());
        }
        peer
    }

    pub fn reply(&self, status: u16, body: &str) {
        self.say(&format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        self.hang_up();
    }

    pub fn say(&self, text: &str) {
        self.said.send(Some(text.to_owned())).unwrap();
    }

    pub fn hang_up(&self) {
        self.said.send(None).unwrap();
    }

    /// Take no other connection until the client has closed this one.
    pub fn stay(&self) {
        self.say("");
    }

    pub async fn request(&mut self) -> Request {
        let next = tokio::time::timeout(Duration::from_secs(5), self.requests.recv());
        next.await.expect("no request came").unwrap()
    }

    /// How many requests the test has yet to take.
    pub fn waiting(&self) -> usize {
        self.requests.len()
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What `service` is sent to answer `transcript`, by its own encoder, less the
/// cache marks, which move with the end of a request.
pub(crate) fn sent(service: &str, model: &str, transcript: &[ChatMessage]) -> serde_json::Value {
    fn unmarked(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                fields.remove("cache_control");
                fields.values_mut().for_each(unmarked);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(unmarked),
            _ => {}
        }
    }
    let engine = super::Pool::direct_for_test();
    let mut peer = EXECUTOR.block_on(Peer::start());
    let mut account = super::Account::built_in(service);
    account.service.endpoint = format!("{}/v1/", peer.url);
    let provider = engine.keyed_for_test(&account, "key", model);
    peer.reply(400, "{}");
    let request = super::Request {
        system: "system",
        transcript: &|_| transcript.to_vec(),
        tools: Toolset::default(),
        search: false,
        lasting: true,
        cache_key: "test",
    };
    let cancel = SessionScope::default().child();
    let _ = provider.complete(request, &mut |_| {}, &unrecorded(), &cancel);
    let body = EXECUTOR.block_on(peer.request()).body;
    let mut body = serde_json::from_str(&body).expect("a request is JSON");
    unmarked(&mut body);
    body
}
