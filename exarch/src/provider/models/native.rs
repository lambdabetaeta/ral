//! The listings Anthropic, Gemini and `DeepSeek` serve themselves, which —
//! unlike genai's — report each model's context window.

use super::Listed;
use crate::provider::error::body_detail;
use crate::provider::identity::Account;
use crate::provider::{Admission, Submission, admit};
use futures_util::{TryStreamExt, stream};
use genai::adapter::AdapterKind;
use reqwest::{Client, RequestBuilder};
use serde_json::Value;
use std::collections::HashSet;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const PAGE_SIZE: &str = "1000";

/// One page of a listing, and the cursor of the next, if any.
type Page = (Vec<Listed>, Option<String>);

/// A provider's own listing: where it lives, how a key is presented, how it
/// pages, and how a page reads.
pub(super) struct Native {
    base: &'static str,
    authorise: fn(RequestBuilder, &str) -> RequestBuilder,
    /// The page-size and cursor parameters; `None` for a listing that arrives whole.
    paging: Option<(&'static str, &'static str)>,
    page: fn(&Value) -> Result<Page, String>,
}

static ANTHROPIC: Native = Native {
    base: "https://api.anthropic.com/v1/",
    authorise: |request, key| {
        request
            .header("x-api-key", key)
            .header("anthropic-version", ANTHROPIC_VERSION)
    },
    paging: Some(("limit", "after_id")),
    page: anthropic_page,
};

static GEMINI: Native = Native {
    base: "https://generativelanguage.googleapis.com/v1beta/",
    authorise: |request, key| request.header("x-goog-api-key", key),
    paging: Some(("pageSize", "pageToken")),
    page: gemini_page,
};

static DEEPSEEK: Native = Native {
    base: "https://api.deepseek.com/v1/",
    authorise: |request, key| request.bearer_auth(key),
    paging: None,
    page: deepseek_page,
};

impl Native {
    /// `None` leaves the listing to genai, which reports no window.
    pub(super) fn of(adapter: AdapterKind) -> Option<&'static Self> {
        match adapter {
            AdapterKind::Anthropic => Some(&ANTHROPIC),
            AdapterKind::Gemini => Some(&GEMINI),
            AdapterKind::DeepSeek => Some(&DEEPSEEK),
            _ => None,
        }
    }

    /// Every page of `account`'s listing, followed to the last.
    pub(super) async fn list(
        &self,
        account: &Account,
        key: &str,
        admission: Option<&Admission>,
    ) -> Result<Vec<Listed>, String> {
        let client = &crate::provider::tls::client();
        // The cursor still to fetch (`None` before the first page); `None` once the last is in.
        stream::try_unfold(
            (Some(None), HashSet::new()),
            move |(pending, mut seen): (Option<Option<String>>, HashSet<String>)| async move {
                let Some(cursor) = pending else {
                    return Ok(None);
                };
                let (models, next) = self
                    .fetch(client, account, key, cursor.as_deref(), admission)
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
        key: &str,
        cursor: Option<&str>,
        admission: Option<&Admission>,
    ) -> Result<Page, String> {
        let params: Vec<_> = self
            .paging
            .into_iter()
            .flat_map(|(size, after)| {
                std::iter::once((size, PAGE_SIZE)).chain(cursor.map(|at| (after, at)))
            })
            .collect();
        let request = (self.authorise)(client.get(self.url(account, &params)?), key);
        admit(admission, Submission::Catalog).map_err(|why| why.describe())?;
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!("HTTP {status}: {}", body_detail(&body)));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|e| format!("unreadable listing: {e}"))?;
        (self.page)(&body)
    }

    /// The account's `models` URL — its declared endpoint, else this listing's
    /// base — with `params` percent-encoded onto it.
    fn url(&self, account: &Account, params: &[(&str, &str)]) -> Result<reqwest::Url, String> {
        let base = account.service.endpoint.as_deref().unwrap_or(self.base);
        let sep = if base.ends_with('/') { "" } else { "/" };
        reqwest::Url::parse_with_params(&format!("{base}{sep}models"), params)
            .map_err(|e| format!("bad endpoint {base}: {e}"))
    }
}

/// A window of `0` or `null` on the wire is no window.
fn window(wire: &Value) -> Option<u64> {
    wire.as_u64().filter(|&n| n > 0)
}

fn catalog<'a>(body: &'a Value, key: &str) -> Result<&'a [Value], String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("invalid model listing: `{key}` must be an array"))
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

/// One page of Anthropic's `GET /models`, and the `after_id` of the next.
fn anthropic_page(body: &Value) -> Result<Page, String> {
    let listed = catalog(body, "data")?
        .iter()
        .map(|m| {
            Ok(Listed {
                id: id_of(m, "id")?,
                context_window: window(&m["max_input_tokens"]),
            })
        })
        .collect::<Result<_, String>>()?;
    let has_more = body["has_more"]
        .as_bool()
        .ok_or("invalid model listing: `has_more` must be a boolean")?;
    let next = has_more.then(|| id_of(body, "last_id")).transpose()?;
    Ok((listed, next))
}

/// `DeepSeek`'s `GET /models`, which has no paging.
fn deepseek_page(body: &Value) -> Result<Page, String> {
    let listed = catalog(body, "data")?
        .iter()
        .map(|m| {
            Ok(Listed {
                id: id_of(m, "id")?,
                context_window: window(&m["context_window"]),
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((listed, None))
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
            Ok(Listed {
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
                &DEEPSEEK,
                json!({"data": [{"id": "flash", "context_window": 1_000_000}, {"id": "bare"}]}),
                vec![("flash", Some(1_000_000)), ("bare", None)],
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
                .map(|(id, context_window)| Listed {
                    context_window,
                    ..Listed::bare(id)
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
            (&DEEPSEEK, json!({"data": null}), "data"),
            (&DEEPSEEK, json!({"data": [{"id": "good"}, {}]}), "id"),
            (&DEEPSEEK, json!({"data": [{"id": 42}]}), "id"),
            (&DEEPSEEK, json!({"data": [{"id": "  "}]}), "id"),
            (&GEMINI, json!([]), "object"),
            (&GEMINI, json!({"models": true}), "models"),
            (&GEMINI, json!({"models": [{"name": "models/ "}]}), "name"),
            (&GEMINI, json!({"nextPageToken": 42}), "nextPageToken"),
        ] {
            let refused = (native.page)(&body).unwrap_err();
            assert!(refused.contains(field), "{body}: {refused}");
        }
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
