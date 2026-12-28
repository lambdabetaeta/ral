//! What a server says, read: the HTTP reply, its event stream and its JSON.

use super::{REVISION, Server};
use crate::failure::{McpFailure, one_line};
use crate::provider::credential::redacted;
use crate::provider::worded_struck;
use ral_core::data::Bytes;
use ral_core::data::datum::Datum;
use ral_core::ty::Typed;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::value::RawValue;

/// What a server offers, and what of it cannot be used.
#[derive(Debug, Default, Datum, Typed)]
pub(crate) struct Listing {
    pub tools: Vec<Offer>,
    pub events: Vec<Offer>,
    pub refused: Vec<Refused>,
}

/// A tool, or a type of event, whose `output` is its payload; schemas are JSON text as the
/// server wrote it.
#[derive(Debug, Deserialize, Datum, Typed)]
pub(crate) struct Offer {
    pub name: String,
    pub description: Option<String>,
    #[serde(rename = "inputSchema", deserialize_with = "written")]
    pub input: String,
    #[serde(
        rename = "outputSchema",
        alias = "payloadSchema",
        default,
        deserialize_with = "written"
    )]
    pub output: Option<String>,
}

#[derive(Debug, Datum, Typed)]
pub(crate) struct Refused {
    pub name: String,
    pub why: String,
}

/// What a tool returned; `json` is its `structuredContent` as written, or empty.
#[derive(Debug, Datum, Typed)]
pub(crate) struct Answer {
    pub text: String,
    pub json: String,
    pub data: Vec<Blob>,
}

#[derive(Debug, Datum, Typed)]
pub(crate) struct Blob {
    pub mime: String,
    pub bytes: Bytes,
}

/// JSON as the server wrote it, a `null` too.
fn written<'de, D: Deserializer<'de>, T: From<String>>(json: D) -> Result<T, D::Error> {
    <&RawValue>::deserialize(json).map(|json| json.get().to_owned().into())
}

/// `text`, a stranger's, on one line and cut.
pub(super) fn said(text: &str) -> String {
    one_line(text.chars().take(400).collect::<String>().trim())
}

/// `text` as a `T`. It costs no stack: serde bounds the depth of what is read, and what it does
/// not read it passes over in a loop.
pub(super) fn read<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, McpFailure> {
    serde_json::from_str(text).map_err(|why| {
        let why = said(&why.to_string());
        McpFailure::Unsure(format!("the reply breaks the protocol: {why}"))
    })
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    #[serde(borrow)]
    error: Option<Fault<'a>>,
}

#[derive(Deserialize)]
struct Fault<'a> {
    code: i64,
    message: String,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

impl Fault<'_> {
    fn told(self) -> String {
        let data = self.data.map_or("", RawValue::get);
        format!("error {}, {} {data}", self.code, self.message)
    }
}

impl Server<'_> {
    pub(super) fn worded(&self, why: &reqwest::Error) -> String {
        let secrets: Vec<_> = self.token.iter().collect();
        worded_struck(why, &secrets).message
    }

    /// Send `request`, and read the `result` that answers it in at most `left` bytes.
    pub(super) async fn ask(
        &self,
        request: reqwest::Request,
        left: &mut usize,
    ) -> Result<String, McpFailure> {
        let lost = |why: &str| McpFailure::Unsure(format!("the reply was lost: {why}"));
        let cut = |why| lost(&self.worded(&why));
        let mut response = match self.client.execute(request).await {
            Err(why) if why.is_connect() => {
                let why = self.worded(&why);
                return Err(McpFailure::Unrun(format!(
                    "the server was not reached: {why}"
                )));
            }
            sent => sent.map_err(cut)?,
        };
        let status = response.status();
        let limited = status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::FORBIDDEN && response.headers().contains_key(RETRY_AFTER);
        let kind = (response.headers().get(CONTENT_TYPE)).map(HeaderValue::as_bytes);
        let kind = kind.unwrap_or_default().to_ascii_lowercase();
        let streamed = kind.starts_with(b"text/event-stream");
        let (mut line, mut message) = (Vec::new(), Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(cut)? {
            let most = "exarch reads 16 MiB of a call, and 4 MiB of a listing";
            *left = (left.checked_sub(chunk.len())).ok_or_else(|| lost(most))?;
            if !streamed {
                message.extend_from_slice(&chunk);
                continue;
            }
            for byte in chunk {
                if byte != b'\n' {
                    line.push(byte);
                    continue;
                }
                match line.strip_suffix(b"\r").unwrap_or(&line) {
                    // JSON does not mind the space that may follow the colon.
                    [b'd', b'a', b't', b'a', b':', data @ ..] => {
                        message.extend_from_slice(data);
                        message.push(byte);
                    }
                    [] if ends(&message) => return self.judge(status, limited, &message),
                    [] => message.clear(),
                    _ => {}
                }
                line.clear();
            }
        }
        if streamed && status.is_success() {
            return Err(lost("the stream ended before it"));
        }
        self.judge(status, limited, &message)
    }

    /// The `result` in a reply, as written, or what the reply says instead. What is `limited`
    /// may be asked for again.
    fn judge(&self, status: StatusCode, limited: bool, reply: &[u8]) -> Result<String, McpFailure> {
        // Struck before it is parsed or quoted.
        let secrets: Vec<_> = self.token.iter().collect();
        let text = redacted(&String::from_utf8_lossy(reply), &secrets);
        let message: Option<Message<'_>> = serde_json::from_str(&text).ok();
        let result = message.as_ref().and_then(|message| message.result);
        // Whatever the status: a tool may have done half of its work.
        if let Some(result) = result {
            return complete(result.get());
        }
        let fault = message.and_then(|message| message.error);
        let code = fault.as_ref().map(|fault| fault.code);
        let said = said(&fault.map_or_else(|| text.clone(), Fault::told));
        let address = self.address;
        let advice = match (status.as_u16(), code) {
            _ if limited => "it limits how often it is asked".into(),
            (401 | 403, _) if address.is_here() => "exarch sends no token over http".into(),
            (401 | 403, _) => format!("a person saves a token with `exarch login {address}`"),
            (300..=399, _) => "exarch follows no redirect: name the address it leads to".into(),
            (200..=299, Some(_)) => "the server's own error".into(),
            _ => format!("exarch speaks MCP revision {REVISION} alone: does this address?"),
        };
        let why = format!("the server answered HTTP {status}: {said} ({advice})");
        // A tool's own fault has none of these codes.
        let failed = match (code, status.as_u16()) {
            // It may pass: a listing that is out of date, or a quota.
            (Some(-32020 | -32025), _) => McpFailure::Unrun,
            (Some(-32700 | -32602..=-32600 | -32024..=-32021 | -32026), _)
            | (Some(_), 401 | 403 | 404)
            | (None, 401 | 403) => {
                if limited {
                    McpFailure::Unrun
                } else {
                    McpFailure::Refused
                }
            }
            (None, 400..=499) => McpFailure::Unrun,
            _ => McpFailure::Unsure,
        };
        Err(failed(why))
    }
}

/// `result`, where it is the whole of it.
fn complete(result: &str) -> Result<String, McpFailure> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Whole {
        #[serde(default, deserialize_with = "written")]
        result_type: String,
    }
    match &*read::<Whole>(result)?.result_type {
        "" | r#""complete""# => Ok(result.to_owned()),
        other => Err(McpFailure::Unsure(format!(
            "the server wants a further round, or answers with what exarch does not know: \
             its resultType is `{}`",
            said(other)
        ))),
    }
}

/// Whether `message` answers the request: a notification has neither part.
fn ends(message: &[u8]) -> bool {
    serde_json::from_slice::<Message<'_>>(message)
        .is_ok_and(|message| message.result.is_some() || message.error.is_some())
}

/// One page of `tools/list` or `events/list`.
#[derive(Deserialize)]
pub(super) struct Page {
    #[serde(alias = "events")]
    pub tools: Vec<Offer>,
    #[serde(rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

/// The most events that a look brings.
pub(super) const MOST_EVENTS: usize = 10;

/// What a look for events brought.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Polled {
    /// Each as the server wrote it, on one line; one over 4 KiB is cut and says so.
    #[serde(deserialize_with = "lines")]
    pub events: Vec<String>,
    pub cursor: String,
    /// The server may have skipped some before these.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default, deserialize_with = "millis")]
    pub next_poll_ms: u64,
}

/// No event is parsed, so none can spoil the reply. They are counted before any is copied.
fn lines<'de, D: Deserializer<'de>>(json: D) -> Result<Vec<String>, D::Error> {
    let events = Vec::<&RawValue>::deserialize(json)?;
    if events.len() > MOST_EVENTS {
        return Err(D::Error::custom("more than ten events"));
    }
    Ok(events.into_iter().map(line).collect())
}

/// A number, however it is spelled; anything else, or one below zero, is no wish for a wait.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the cast stops at both ends"
)]
fn millis<'de, D: Deserializer<'de>>(json: D) -> Result<u64, D::Error> {
    <&RawValue>::deserialize(json).map(|json| json.get().parse().unwrap_or(0.0_f64) as u64)
}

/// `event` with nothing that any reader takes for a line break. In JSON such a character is a
/// blank or stands in a string.
fn line(event: &RawValue) -> String {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let mut line = event.get().replace(breaks, " ");
    if line.len() > 4 << 10 {
        line.truncate(line.floor_char_boundary(4 << 10));
        line.push_str(" [cut: exarch keeps 4 KiB of an event]");
    }
    line
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Called<'a> {
    #[serde(borrow)]
    content: Vec<&'a RawValue>,
    #[serde(default, deserialize_with = "written")]
    structured_content: String,
    is_error: Option<bool>,
}

/// A content block, or the resource in one, as far as it is read.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Block {
    r#type: String,
    text: Option<String>,
    #[serde(alias = "blob")]
    data: Option<String>,
    mime_type: Option<String>,
    resource: Option<Box<Self>>,
}

impl Block {
    fn blob(self) -> Option<Blob> {
        let mime = || "application/octet-stream".into();
        Some(Blob {
            bytes: Bytes::from_base64(&self.data?).ok()?,
            mime: self.mime_type.unwrap_or_else(mime),
        })
    }
}

/// The answer in the `result` of a `tools/call`. A block that is not read stays the JSON that it is.
pub(super) fn answer(result: &str) -> Result<Answer, McpFailure> {
    let called: Called<'_> = read(result)?;
    let (mut text, mut between, mut data) = (String::new(), "", Vec::new());
    for written in called.content {
        let block: Block = serde_json::from_str(written.get()).unwrap_or_default();
        let (told, blob) = match &*block.r#type {
            "text" => (block.text, None),
            "image" | "audio" => (None, block.blob()),
            "resource" => (None, block.resource.and_then(|resource| resource.blob())),
            _ => (None, None),
        };
        if let Some(blob) = blob {
            data.push(blob);
            continue;
        }
        text.push_str(std::mem::replace(&mut between, "\n"));
        text.push_str(told.as_deref().unwrap_or_else(|| written.get()));
    }
    let json = called.structured_content;
    if called.is_error != Some(true) {
        return Ok(Answer { text, json, data });
    }
    if text.is_empty() {
        text = format!("the tool failed, and said only: {json}");
    }
    text.truncate(text.floor_char_boundary(16 << 10));
    text.retain(|c| c == '\n' || c == '\t' || !c.is_control());
    Err(McpFailure::Tool(text))
}
