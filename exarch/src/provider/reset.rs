//! What a 429 says: when the provider may be asked again, read from every
//! convention that names it, and what ran out. `at` takes the latest instant
//! any names: asking before the last named clock runs out is refused again.

use super::error::Limit;
use crate::failure::response::error_object;
use jiff::Timestamp;
use jiff::fmt::rfc2822::DateTimeParser;
use reqwest::header::HeaderMap;
use serde_json::{Map, Value};
use std::time::Duration;

/// The error-object keys that name a reset, each read by [`epoch_or_delta`].
pub(crate) const BODY_KEYS: &[&str] = &[
    "resets_at",
    "resets_in_seconds",
    "retry_after_seconds",
    "retry_after",
];

/// Error `type`s and `code`s of a quota or credit spent, which no wait clears.
const UNWAITABLE: &[&str] = &[
    "insufficient_quota",
    "usage_not_included",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    // The plan's cap, whose reset the route does not name: no wait the loop could sit out.
    "subscription_sharing_usage_limit_exceeded",
];

/// Error `type`s and `code`s of a plan's allowance spent, account-wide.
const ALLOWANCE: &[&str] = &["usage_limit_reached"];

pub(super) fn at(
    headers: Option<&HeaderMap>,
    body: Option<&Value>,
    msg: &str,
    now: Timestamp,
) -> Option<Timestamp> {
    let from_headers = headers.into_iter().flat_map(|h| {
        [
            retry_after_ms(h, now),
            retry_after(h, now),
            ratelimit_reset(h, now),
        ]
    });
    let from_body = body
        .and_then(error_object)
        .into_iter()
        .flat_map(|o| [named(o, now), retry_info(o, now), relayed_limit(o, now)]);
    from_headers
        .chain(from_body)
        .flatten()
        .max()
        .or_else(|| parse_retry_after(msg).and_then(|wait| now.checked_add(wait).ok()))
}

/// A quota or credit spent rather than a rate exceeded.
pub(super) fn unwaitable(body: &Value) -> bool {
    names(body, UNWAITABLE)
}

/// What `body` names as run out: the plan's allowance, or else a rate.
pub(super) fn limit(body: &Value) -> Limit {
    if names(body, ALLOWANCE) {
        Limit::Allowance
    } else {
        Limit::Rate
    }
}

/// Whether the error's `type` or `code` is one of `list`.
fn names(body: &Value, list: &[&str]) -> bool {
    error_object(body).is_some_and(|o| {
        ["type", "code"]
            .iter()
            .filter_map(|k| o.get(*k)?.as_str())
            .any(|s| list.contains(&s))
    })
}

fn retry_after_ms(headers: &HeaderMap, now: Timestamp) -> Option<Timestamp> {
    after(now, header_number(headers, "retry-after-ms")? / 1000.0)
}

/// Delta seconds, or the HTTP-date RFC 9110 also allows.
fn retry_after(headers: &HeaderMap, now: Timestamp) -> Option<Timestamp> {
    let value = headers.get("retry-after")?.to_str().ok()?.trim();
    match value.parse::<f64>() {
        Ok(secs) => after(now, secs),
        Err(_) => DateTimeParser::new().parse_timestamp(value).ok(),
    }
}

fn ratelimit_reset(headers: &HeaderMap, now: Timestamp) -> Option<Timestamp> {
    ["x-ratelimit-reset", "ratelimit-reset"]
        .iter()
        .filter_map(|name| epoch_or_delta(header_number(headers, name)?, now))
        .max()
}

fn named(obj: &Map<String, Value>, now: Timestamp) -> Option<Timestamp> {
    BODY_KEYS
        .iter()
        .filter_map(|k| epoch_or_delta(number(obj.get(*k)?)?, now))
        .max()
}

/// Gemini's `google.rpc.RetryInfo` detail, whose `retryDelay` reads `"38s"`.
fn retry_info(obj: &Map<String, Value>, now: Timestamp) -> Option<Timestamp> {
    obj.get("details")?
        .as_array()?
        .iter()
        .filter(|d| {
            d.get("@type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.ends_with("google.rpc.RetryInfo"))
        })
        .filter_map(|d| {
            let secs = d.get("retryDelay")?.as_str()?.strip_suffix('s')?;
            after(now, secs.trim().parse().ok()?)
        })
        .max()
}

/// The upstream's `x-ratelimit-reset`, as a gateway relays it in `metadata`.
fn relayed_limit(obj: &Map<String, Value>, now: Timestamp) -> Option<Timestamp> {
    obj.get("metadata")?
        .get("headers")?
        .as_object()?
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("x-ratelimit-reset"))
        .filter_map(|(_, v)| epoch_or_delta(number(v)?, now))
        .max()
}

/// Magnitude alone tells the three vendor conventions apart, since no real
/// wait is 31 years long: epoch milliseconds, epoch seconds, or a delta.
fn epoch_or_delta(n: f64, now: Timestamp) -> Option<Timestamp> {
    if n >= 1e12 {
        after(Timestamp::UNIX_EPOCH, n / 1000.0)
    } else if n >= 1e9 {
        after(Timestamp::UNIX_EPOCH, n)
    } else {
        after(now, n)
    }
}

fn after(now: Timestamp, secs: f64) -> Option<Timestamp> {
    now.checked_add(Duration::try_from_secs_f64(secs).ok()?)
        .ok()
}

/// A JSON number, or a string holding one.
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| parse(v.as_str()?))
}

fn header_number(headers: &HeaderMap, name: &str) -> Option<f64> {
    parse(headers.get(name)?.to_str().ok()?)
}

fn parse(text: &str) -> Option<f64> {
    text.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

/// The last resort when nothing structural names a reset: genai surfaces some
/// 429s with the wait only in their text. Missing is fine — the retry loop
/// then backs off exponentially.
fn parse_retry_after(msg: &str) -> Option<Duration> {
    let needle = "retry-after";
    // Slice the lowercased copy, never the original with an offset taken from
    // it: a char whose lowercasing changes byte length (`İ`) shifts every later
    // offset, so `&msg[i..]` could land mid-character and panic.
    let lower = msg.to_lowercase();
    let i = lower.find(needle)?;
    let tail = &lower[i + needle.len()..];
    let digits: String = tail
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    let secs: u64 = digits.parse().ok()?;
    Some(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use serde_json::json;

    const NOW: i64 = 1_700_000_000;

    fn now() -> Timestamp {
        Timestamp::from_second(NOW).unwrap()
    }

    fn millis_after_now(millis: i64) -> Option<Timestamp> {
        Timestamp::from_millisecond(NOW * 1000 + millis).ok()
    }

    fn header(name: &'static str, value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn a_header_names_an_instant_or_a_wait() {
        let epoch = (NOW + 90).to_string();
        for (name, value, millis) in [
            ("retry-after-ms", "1500.5", None),
            ("retry-after", "7", Some(7_000)),
            ("x-ratelimit-reset", &epoch, Some(90_000)),
            ("ratelimit-reset", "45", Some(45_000)),
        ] {
            let read = at(Some(&header(name, value)), None, "", now());
            let expected = match millis {
                Some(millis) => millis_after_now(millis),
                None => now().checked_add(Duration::from_micros(1_500_500)).ok(),
            };
            assert_eq!(read, expected, "{name}");
        }
        // A date already past is read as that instant, not floored here.
        let past = header("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT");
        let read = at(Some(&past), None, "", now());
        assert_eq!(read, Timestamp::from_second(784_111_777).ok());
    }

    #[test]
    fn a_body_names_an_instant_or_a_wait() {
        let relayed = ((NOW + 60) * 1000).to_string();
        let delay = |delay| {
            json!({"error": {"details": [
                {"@type": "type.googleapis.com/google.rpc.Help"},
                {"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": delay},
            ]}})
        };
        let waits = BODY_KEYS[1..].iter();
        let waits = waits.map(|key| (json!({"error": {(*key): 120}}), 120_000));
        for (body, millis) in waits.chain([
            (json!({"error": {"resets_at": NOW + 18_000}}), 18_000_000),
            (json!({"retry_after": "30"}), 30_000),
            (delay("38s"), 38_000),
            (delay("0.5s"), 500),
            (
                json!({"error": {"metadata": {"headers": {"X-RateLimit-Reset": relayed}}}}),
                60_000,
            ),
        ]) {
            let read = at(None, Some(&body), "", now());
            assert_eq!(read, millis_after_now(millis), "{body}");
        }
    }

    #[test]
    fn the_latest_structural_instant_wins_and_text_answers_only_alone() {
        let headers = header("retry-after", "10");
        let body = json!({"error": {"resets_at": NOW + 3600, "retry_after": 5}});
        let read = at(Some(&headers), Some(&body), "retry-after: 99999", now());
        assert_eq!(read, millis_after_now(3_600_000));
        let text = |text| at(None, None, text, now());
        assert_eq!(text("429 retry-after: 12"), millis_after_now(12_000));
        assert_eq!(text("429 too many"), None);
        // Lowercasing `İ` lengthens it, so an offset found there misses here.
        assert_eq!(text("İ retry-after: 9 seconds"), millis_after_now(9_000));
    }
}
