//! `OpenRouter`'s effective spending budget: `GET /api/v1/key`.

use crate::provider::allowance::{Allowance, BudgetKind, BudgetReset, Consumption, Scope, Unit};
use crate::provider::credential::{Credential, Roster};
use crate::provider::error::body_detail;
use crate::provider::identity::Account;
use crate::provider::models::blocking_runtime;
use crate::provider::{Admission, Submission, admit};
use jiff::Timestamp;
use serde::Deserialize;

const KEY_URL: &str = "https://openrouter.ai/api/v1/key";

pub(in crate::provider::allowance) fn read(
    account: &Account,
    credential: &Credential,
    roster: &Roster,
    admission: Option<&Admission>,
) -> Result<Vec<Allowance>, String> {
    let Credential::ApiKey(key) = credential else {
        return Err(format!(
            "{} authenticates with a login, not an API key: OpenRouter's \
             budget endpoint has nothing to read for it",
            roster.label(account)
        ));
    };
    let key = key.clone();
    let runtime = blocking_runtime("openrouter budget")?;
    runtime.block_on(async move {
        let request = crate::provider::tls::client()
            .get(KEY_URL)
            .bearer_auth(&key);
        admit(admission, Submission::Meter).map_err(|why| why.describe())?;
        let response = request
            .send()
            .await
            .map_err(|e| format!("read budget for {}: {e}", roster.label(account)))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!(
                "read budget for {}: OpenRouter returned HTTP {status}: {}",
                roster.label(account),
                body_detail(&body)
            ));
        }
        let body: KeyResponse = response
            .json()
            .await
            .map_err(|e| format!("parse budget for {}: {e}", roster.label(account)))?;
        key_to_allowances(&body)
            .map_err(|e| format!("read budget for {}: {e}", roster.label(account)))
    })
}

#[derive(Deserialize)]
struct KeyResponse {
    data: KeyData,
}

#[derive(Deserialize)]
struct KeyData {
    usage: f64,
    limit: Option<f64>,
    limit_remaining: Option<f64>,
    limit_reset: Option<BudgetReset>,
    #[serde(default)]
    include_byok_in_limit: bool,
    byok_usage: Option<f64>,
    effective_budget: Option<KeyBudget>,
}

#[derive(Deserialize)]
struct KeyBudget {
    scope: BudgetKind,
    limit_usd: f64,
    spend_usd: f64,
    reset_interval: Option<BudgetReset>,
    resets_at: Option<Timestamp>,
}

fn key_to_allowances(body: &KeyResponse) -> Result<Vec<Allowance>, String> {
    let data = &body.data;
    let (kind, reset, used, limit, resets_at) = if let Some(budget) = &data.effective_budget {
        (
            budget.scope,
            budget.reset_interval,
            budget.spend_usd,
            Some(budget.limit_usd),
            budget.resets_at,
        )
    } else {
        let used = match (data.limit, data.limit_remaining) {
            (Some(limit), Some(remaining)) => limit - remaining,
            (Some(_), None) if data.limit_reset.is_some() => {
                return Err(
                    "OpenRouter disclosed a resetting key limit without its remaining amount; \
                     lifetime usage cannot measure this budget"
                        .into(),
                );
            }
            _ => {
                let byok = if data.include_byok_in_limit {
                    data.byok_usage.ok_or(
                        "OpenRouter includes BYOK spend in this budget but disclosed no BYOK usage",
                    )?
                } else {
                    0.0
                };
                data.usage + byok
            }
        };
        (
            BudgetKind::Key,
            data.limit.and(data.limit_reset),
            used,
            data.limit,
            None,
        )
    };
    Ok(vec![Allowance {
        scope: Scope::Budget { kind, reset },
        used: Consumption::Counted {
            used: dollars_to_cents(used),
            limit: limit.map(dollars_to_cents),
            unit: Unit::Dollars,
        },
        resets_at,
    }])
}

/// `Unit::Dollars` counts cents; overspending is retained, never a negative spend.
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "clamped to 0.0.. above; a dollar figure this large would already be a vendor error"
)]
fn dollars_to_cents(dollars: f64) -> u64 {
    (dollars.max(0.0) * 100.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(data: &str) -> Result<Allowance, String> {
        let wire: KeyResponse = serde_json::from_str(&format!(r#"{{"data": {data}}}"#)).unwrap();
        Ok(key_to_allowances(&wire)?.remove(0))
    }

    /// `usage` counts a key's whole life, and `effective_budget` is whichever
    /// limit binds first.
    #[test]
    fn a_budget_is_measured_by_what_binds_it() {
        for (data, percent, label, figure) in [
            (
                r#"{"usage": 160, "limit": 100, "limit_remaining": 80, "limit_reset": "monthly"}"#,
                Some(20),
                "key budget · monthly",
                "$20.00 used / $100.00 · $80.00 remaining",
            ),
            (
                r#"{"usage": 160, "limit": 100, "limit_remaining": 80, "limit_reset": "monthly",
                    "effective_budget": {
                        "scope": "workspace", "limit_usd": 10, "spend_usd": 9.5,
                        "remaining_usd": 0.5, "reset_interval": "weekly",
                        "resets_at": "2026-11-02T00:00:00Z"}}"#,
                Some(95),
                "workspace budget · weekly · resets in 1d 00h",
                "$9.50 used / $10.00 · $0.50 remaining",
            ),
            (
                r#"{"usage": 160, "limit": null, "effective_budget": {
                    "scope": "member", "limit_usd": 50, "spend_usd": 40,
                    "remaining_usd": 10, "reset_interval": "daily", "resets_at": null}}"#,
                Some(80),
                "member guardrail budget · daily",
                "$40.00 used / $50.00 · $10.00 remaining",
            ),
            (
                r#"{"usage": 12.4, "limit": null}"#,
                None,
                "key budget · lifetime",
                "$12.40 used · no published cap · account balance unknown",
            ),
            (
                r#"{"usage": 0, "limit": 0, "limit_remaining": 0}"#,
                Some(100),
                "key budget · lifetime",
                "$0.00 used / $0.00 · $0.00 remaining",
            ),
            (
                r#"{"usage": 160, "limit": 100, "limit_remaining": -5}"#,
                Some(100),
                "key budget · lifetime",
                "$105.00 used / $100.00 · $0.00 remaining",
            ),
        ] {
            let allowance = parse(data).unwrap();
            assert_eq!(allowance.percent(), percent, "{data}");
            let now: Timestamp = "2026-11-01T00:00:00Z".parse().unwrap();
            assert_eq!(allowance.label_at(now), label);
            assert_eq!(allowance.figure_text(), figure);
            assert_eq!(allowance.scope.renews(), !label.contains("lifetime"));
        }
    }

    /// Spend on the user's own keys counts only where the limit covers it, and
    /// a published remainder already counts it.
    #[test]
    fn spend_on_ones_own_keys_counts_once_and_only_if_limited() {
        for (rest, percent) in [
            (r#""include_byok_in_limit": false"#, 20),
            (r#""include_byok_in_limit": true"#, 30),
            (
                r#""include_byok_in_limit": true, "limit_remaining": 70"#,
                30,
            ),
        ] {
            let data = format!(r#"{{"usage": 20, "limit": 100, "byok_usage": 10, {rest}}}"#);
            assert_eq!(parse(&data).unwrap().percent(), Some(percent), "{rest}");
        }
    }

    #[test]
    fn a_resetting_budget_without_a_remainder_is_not_guessed() {
        let error = parse(r#"{"usage": 160, "limit": 100, "limit_reset": "monthly"}"#);
        assert!(
            error
                .unwrap_err()
                .contains("lifetime usage cannot measure this budget")
        );
    }
}
