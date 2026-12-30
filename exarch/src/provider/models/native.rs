//! Listing models over HTTP: Anthropic's and Gemini's own shapes, and the
//! `OpenAI` one every other adapter's service answers. A context window is
//! reported where the service states one.

use super::ListedModel;
use crate::provider::credential::Secret;
use crate::provider::identity::Account;
use crate::provider::{Admission, fetch_json};
use futures_util::{TryStreamExt, stream};
use genai::adapter::AdapterKind;
use reqwest::{Client, RequestBuilder};
use serde_json::Value;
use std::collections::HashSet;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const PAGE_SIZE: &str = "1000";

/// One page of a listing, and the cursor of the next, if any.
type Page = (Vec<ListedModel>, Option<String>);

/// A listing's shape: how a key is presented, how it pages, and how a page
/// reads.
pub(super) struct Native {
    authorise: fn(RequestBuilder, &str) -> RequestBuilder,
    /// The page-size and cursor parameters; `None` for a listing that arrives whole.
    paging: Option<(&'static str, &'static str)>,
    page: fn(&Value) -> Result<Page, String>,
}

static ANTHROPIC: Native = Native {
    authorise: |request, key| {
        request
            .header("x-api-key", key)
            .header("anthropic-version", ANTHROPIC_VERSION)
    },
    paging: Some(("limit", "after_id")),
    page: anthropic_page,
};

static GEMINI: Native = Native {
    authorise: |request, key| request.header("x-goog-api-key", key),
    paging: Some(("pageSize", "pageToken")),
    page: gemini_page,
};

static OPENAI: Native = Native {
    authorise: |request, key| request.bearer_auth(key),
    paging: None,
    page: openai_page,
};

impl Native {
    pub(super) fn of(adapter: AdapterKind) -> &'static Self {
        match adapter {
            AdapterKind::Anthropic => &ANTHROPIC,
            AdapterKind::Gemini => &GEMINI,
            _ => &OPENAI,
        }
    }

    /// Every page of `account`'s listing, followed to the last.
    pub(super) async fn list(
        &self,
        client: &Client,
        account: &Account,
        key: &Secret,
        admit: &Admission,
    ) -> Result<Vec<ListedModel>, String> {
        // The cursor still to fetch (`None` before the first page); `None` once the last is in.
        stream::try_unfold(
            (Some(None), HashSet::new()),
            move |(pending, mut seen): (Option<Option<String>>, HashSet<String>)| async move {
                let Some(cursor) = pending else {
                    return Ok(None);
                };
                let (models, next) = self
                    .fetch(client, account, key, cursor.as_deref(), admit)
                    .await?;
                record_cursor(next.as_deref(), &mut seen)?;
                Ok(Some((models, (next.map(Some), seen))))
            },
        )
        .try_concat()
        .await
    }

    /// One page, from `cursor` on.
    async fn fetch(
        &self,
        client: &Client,
        account: &Account,
        key: &Secret,
        cursor: Option<&str>,
        admit: &Admission,
    ) -> Result<Page, String> {
        let params: Vec<_> = self
            .paging
            .into_iter()
            .flat_map(|(size, after)| {
                std::iter::once((size, PAGE_SIZE)).chain(cursor.map(|at| (after, at)))
            })
            .collect();
        let request = (self.authorise)(client.get(url(account, &params)?), key.expose());
        let body: Value = fetch_json(request, &[key], admit).await?;
        (self.page)(&body)
    }
}

/// The account's `models` URL with `params` percent-encoded onto it.
fn url(account: &Account, params: &[(&str, &str)]) -> Result<reqwest::Url, String> {
    let base = &account.service.endpoint;
    let mut url = reqwest::Url::parse(&format!("{base}models"))
        .map_err(|e| format!("bad endpoint {base}: {e}"))?;
    // With no parameters it would still write the `?`.
    if !params.is_empty() {
        url.query_pairs_mut().extend_pairs(params);
    }
    Ok(url)
}

/// A window of `0` or `null` in the response is no window.
fn window(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n > 0)
}

fn id_of(entry: &Value, key: &str) -> Result<String, String> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("invalid model listing: `{key}` must be a non-empty string"))
}

fn record_cursor(cursor: Option<&str>, seen: &mut HashSet<String>) -> Result<(), String> {
    if let Some(cursor) = cursor
        && !seen.insert(cursor.to_owned())
    {
        return Err(
            "invalid model listing: pagination cursor repeated; refusing to fetch the same page again"
                .into(),
        );
    }
    Ok(())
}

/// The `data` array of Anthropic's and `OpenAI`'s shapes, a window at the first of `window_at` with one.
fn listed(body: &Value, window_at: &[&str]) -> Result<Vec<ListedModel>, String> {
    body.get("data")
        .and_then(Value::as_array)
        .ok_or("invalid model listing: `data` must be an array")?
        .iter()
        .map(|m| {
            Ok(ListedModel {
                id: id_of(m, "id")?,
                context_window: window_at.iter().find_map(|at| window(&m[at])),
            })
        })
        .collect()
}

/// One page of Anthropic's `GET /models`, and the `after_id` of the next.
fn anthropic_page(body: &Value) -> Result<Page, String> {
    let models = listed(body, &["max_input_tokens"])?;
    let has_more = body["has_more"]
        .as_bool()
        .ok_or("invalid model listing: `has_more` must be a boolean")?;
    let next = has_more.then(|| id_of(body, "last_id")).transpose()?;
    Ok((models, next))
}

/// The `OpenAI` shape of `GET /models`, which has no paging.
fn openai_page(body: &Value) -> Result<Page, String> {
    // OpenRouter says `context_length`, vLLM `max_model_len`.
    let window_at = ["context_window", "context_length", "max_model_len"];
    Ok((listed(body, &window_at)?, None))
}

/// One page of Gemini's `GET /models`, and the `pageToken` of the next.
fn gemini_page(body: &Value) -> Result<Page, String> {
    let body = body
        .as_object()
        .ok_or("invalid model listing: Gemini response must be an object")?;
    // ProtoJSON omits empty repeated fields and accepts null as unset.
    let models = match body.get("models") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(models)) => models.as_slice(),
        Some(_) => return Err("invalid model listing: `models` must be an array".into()),
    };
    let listed = models
        .iter()
        .map(|m| {
            let name = id_of(m, "name")?;
            let id = name.strip_prefix("models/").unwrap_or(&name);
            if id.trim().is_empty() {
                return Err("invalid model listing: `name` must contain a model ID".into());
            }
            Ok(ListedModel {
                id: id.to_owned(),
                context_window: window(&m["inputTokenLimit"]),
            })
        })
        .collect::<Result<_, String>>()?;
    let next = match body.get("nextPageToken") {
        None | Some(Value::Null) => None,
        Some(Value::String(token)) if token.is_empty() => None,
        Some(Value::String(token)) => Some(token.clone()),
        Some(_) => return Err("invalid model listing: `nextPageToken` must be a string".into()),
    };
    Ok((listed, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, client};
    use crate::provider::unrecorded;
    use serde_json::json;

    #[test]
    fn a_page_reads_models_windows_and_the_next_cursor() {
        for (native, body, listed, next) in [
            (
                &ANTHROPIC,
                json!({"data": [
                    {"id": "opus", "max_input_tokens": 200_000},
                    {"id": "old", "max_input_tokens": null},
                    {"id": "older", "max_input_tokens": 0},
                ], "has_more": true, "last_id": "older"}),
                vec![("opus", Some(200_000)), ("old", None), ("older", None)],
                Some("older"),
            ),
            (
                &ANTHROPIC,
                json!({"data": [], "has_more": false, "last_id": "x"}),
                vec![],
                None,
            ),
            (
                &OPENAI,
                json!({"data": [{"id": "flash", "context_window": 1_000_000}, {"id": "bare"}]}),
                vec![("flash", Some(1_000_000)), ("bare", None)],
                None,
            ),
            (
                &OPENAI,
                json!({"data": [{"id": "routed", "context_length": 8}, {"id": "local", "max_model_len": 9}]}),
                vec![("routed", Some(8)), ("local", Some(9))],
                None,
            ),
            (
                &GEMINI,
                json!({"models": [
                    {"name": "models/pro", "inputTokenLimit": 1_048_576},
                    {"name": "bare"},
                ], "nextPageToken": "tok"}),
                vec![("pro", Some(1_048_576)), ("bare", None)],
                Some("tok"),
            ),
            (&GEMINI, json!({}), vec![], None),
            (
                &GEMINI,
                json!({"models": null, "nextPageToken": ""}),
                vec![],
                None,
            ),
        ] {
            let page = (native.page)(&body).unwrap();
            let listed = (listed.into_iter())
                .map(|(id, context_window)| ListedModel {
                    context_window,
                    ..ListedModel::bare(id)
                })
                .collect();
            assert_eq!(page, (listed, next.map(str::to_owned)), "{body}");
        }
    }

    #[test]
    fn a_malformed_page_is_refused_whole_by_its_field() {
        for (native, body, field) in [
            (&ANTHROPIC, json!({"has_more": false}), "data"),
            (&ANTHROPIC, json!({"data": {}, "has_more": false}), "data"),
            (&ANTHROPIC, json!({"data": []}), "has_more"),
            (&ANTHROPIC, json!({"data": [], "has_more": 0}), "has_more"),
            (&ANTHROPIC, json!({"data": [], "has_more": true}), "last_id"),
            (
                &ANTHROPIC,
                json!({"data": [], "has_more": true, "last_id": " "}),
                "last_id",
            ),
            (&OPENAI, json!({"data": null}), "data"),
            (&OPENAI, json!({"data": [{"id": "good"}, {}]}), "id"),
            (&OPENAI, json!({"data": [{"id": 42}]}), "id"),
            (&OPENAI, json!({"data": [{"id": "  "}]}), "id"),
            (&GEMINI, json!([]), "object"),
            (&GEMINI, json!({"models": true}), "models"),
            (&GEMINI, json!({"models": [{"name": "models/ "}]}), "name"),
            (&GEMINI, json!({"nextPageToken": 42}), "nextPageToken"),
        ] {
            let refused = (native.page)(&body).unwrap_err();
            assert!(refused.contains(field), "{body}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_refused_listing_with_a_web_page_for_a_body_says_so_in_one_line() {
        let peer = Peer::start().await;
        peer.reply(
            403,
            "<!DOCTYPE html>\n<html>\n<body>blocked</body>\n</html>",
        );
        let mut account = Account::built_in("openai");
        account.service.endpoint = format!("{}/v1/", peer.url);
        let why = Native::of(AdapterKind::OpenAIResp)
            .list(&client(), &account, &"key".into(), &unrecorded())
            .await
            .unwrap_err();
        assert_eq!(
            why,
            "HTTP 403 Forbidden: the endpoint returned a web page, not an error message"
        );
    }

    #[tokio::test]
    async fn a_refusal_whose_body_breaks_off_says_so() {
        let peer = Peer::start().await;
        peer.say("HTTP/1.1 403 Forbidden\r\nContent-Length: 100\r\n\r\nshort");
        peer.hang_up();
        let mut account = Account::built_in("openai");
        account.service.endpoint = format!("{}/v1/", peer.url);
        let why = Native::of(AdapterKind::OpenAIResp)
            .list(&client(), &account, &"key".into(), &unrecorded())
            .await
            .unwrap_err();
        assert!(
            why.starts_with("HTTP 403 Forbidden: its body broke off"),
            "{why}"
        );
    }

    #[test]
    fn a_repeated_cursor_is_refused_without_disclosing_it() {
        let mut seen = HashSet::new();
        for cursor in [None, Some("secret-a"), Some("secret-b"), None] {
            record_cursor(cursor, &mut seen).unwrap();
        }
        let error = record_cursor(Some("secret-a"), &mut seen).unwrap_err();
        assert!(error.contains("cursor repeated") && !error.contains("secret"));
    }
}
