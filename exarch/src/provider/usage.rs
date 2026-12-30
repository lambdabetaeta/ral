//! Token counts and dollar cost for one turn, and the shared rendering of both.

use super::identity::{Billing, Prices};
use genai::chat::PromptTokensDetails;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// genai's `prompt_tokens`, which already includes both cache counts below;
    /// `ModelPricing::dollars` subtracts them before billing the remainder.
    pub input: u64,
    pub output: u64,
    /// `None` when the provider reports no cache figures; printed `—`, not `0`.
    pub cache_creation: Option<u64>,
    pub cache_read: Option<u64>,
    pub dollars: f64,
    /// Some contribution was subscription; independent of known dollars.
    pub unmetered: bool,
    /// Attempts whose usage the provider never reported (a stream cut short, an
    /// `End` without usage); the other fields cover only the rest, so a total
    /// with any is a lower bound.
    pub unreported: u32,
    /// Metered turns whose price is not known; `dollars` leaves them out, so
    /// it is a lower bound with any.
    #[serde(default)]
    pub unpriced: u32,
    /// The service searched and read the context again, so `input` is what was
    /// spent and no size of the request.
    pub searched: bool,
}

/// Sum two per-turn counts, yielding `None` only when both sides are: a total
/// must not fold "never reported" into a reported zero, which [`Usage::parts`]
/// would then print as `0` rather than `—`.
fn add_opt_u64(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(x), Some(y)) => Some(x + y),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, rhs: Self) {
        self.input += rhs.input;
        self.output += rhs.output;
        self.cache_creation = add_opt_u64(self.cache_creation, rhs.cache_creation);
        self.cache_read = add_opt_u64(self.cache_read, rhs.cache_read);
        self.dollars += rhs.dollars;
        self.unmetered = self.unmetered || rhs.unmetered;
        self.unreported += rhs.unreported;
        self.unpriced += rhs.unpriced;
        self.searched |= rhs.searched;
    }
}

impl std::ops::Add for Usage {
    type Output = Self;

    fn add(mut self, rhs: Self) -> Self {
        self += rhs;
        self
    }
}

/// Humanise a token count with the one format shared by every surface.
pub fn humanize_tokens(n: u64) -> String {
    // Just under a million: otherwise the thousands branch rounds 999_999 to
    // "1000.0k".
    if n >= 999_950 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "display rounding of a token count; magnitude far below 2^52"
        )]
        let millions = n as f64 / 1_000_000.0;
        format!("{millions:.1}m")
    } else if n >= 10_000 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "display rounding of a token count; magnitude far below 2^52"
        )]
        let thousands = n as f64 / 1_000.0;
        let formatted = format!("{thousands:.1}");
        format!("{}k", formatted.strip_suffix(".0").unwrap_or(&formatted))
    } else {
        n.to_string()
    }
}

/// The humanised pieces of a usage line: `Display` below joins them for the
/// log, `tui::line::usage_text` styles the same pieces for the status bar.
pub struct UsageParts {
    pub input: String,
    pub output: String,
    /// `(write, read)`; `None` hides the cache segment entirely.
    pub cache: Option<(String, String)>,
    pub cost: String,
}

impl Usage {
    /// An attempt whose usage never arrived.
    pub(crate) fn unreported(metered: bool) -> Self {
        Self {
            unmetered: !metered,
            unreported: 1,
            ..Self::default()
        }
    }

    /// The input count as a context measurement; `None` when it was never
    /// reported or is not of the request sent.
    pub fn measured_input(&self) -> Option<u64> {
        (self.unreported == 0 && !self.searched).then_some(self.input)
    }

    /// The dollars spent; `None` when they are only a lower bound.
    pub fn exact_dollars(&self) -> Option<f64> {
        (self.unreported == 0 && self.unpriced == 0).then_some(self.dollars)
    }

    pub fn parts(&self) -> UsageParts {
        let field = |value: Option<u64>| match value {
            Some(n) => humanize_tokens(n),
            None => "—".into(),
        };
        // A reported zero hides the segment too: no cache traffic, nothing to say.
        let show_cache = matches!(self.cache_creation, Some(n) if n > 0)
            || matches!(self.cache_read, Some(n) if n > 0);
        let known = match (self.dollars > 0.0, self.unmetered) {
            (true, false) => format!("${:.4}", self.dollars),
            (true, true) => format!("${:.4} + subscription", self.dollars),
            (false, true) => "subscription".into(),
            // No known rate is not evidence that a metered turn was free.
            (false, false) => "—".into(),
        };
        let rest = match (self.unreported > 0, self.unpriced > 0) {
            (true, _) if self.unmetered => " (usage unknown)",
            (true, _) => " + ?",
            (false, true) if self.dollars > 0.0 || self.unmetered => " + ?",
            (false, _) => "",
        };
        UsageParts {
            input: humanize_tokens(self.input),
            output: humanize_tokens(self.output),
            cache: show_cache.then(|| (field(self.cache_creation), field(self.cache_read))),
            cost: format!("{known}{rest}"),
        }
    }
}

impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts = self.parts();
        write!(f, "total {} in / {} out", parts.input, parts.output)?;
        if let Some((write, read)) = &parts.cache {
            write!(f, " [{write} wr/{read} rd]")?;
        }
        write!(f, " · {}", parts.cost)
    }
}

/// The tokens written to live an hour. Where the report does not say how long
/// the entries live, `lasting` says what was asked.
fn hourly(details: Option<&PromptTokensDetails>, lasting: bool) -> u64 {
    let written = details.and_then(|details| match &details.cache_creation_details {
        Some(lives) => lives.ephemeral_1h_tokens,
        None if lasting => details.cache_creation_tokens,
        None => None,
    });
    u64::try_from(written.unwrap_or(0)).unwrap_or(0)
}

/// A turn's [`Usage`] from genai's raw counts, priced as its service's
/// `billing` says: a subscription turn reports tokens but never a cost.  A
/// negative raw count — a provider bug — clamps to `0`; `lasting` is [`hourly`]'s,
/// and `stated` the cost the service gave with the counts.
pub(super) fn usage_from(
    model: &str,
    raw: &genai::chat::Usage,
    billing: Billing,
    lasting: bool,
    searched: bool,
    stated: Option<f64>,
) -> Usage {
    let input = u64::try_from(raw.prompt_tokens.unwrap_or(0)).unwrap_or(0);
    let output = u64::try_from(raw.completion_tokens.unwrap_or(0)).unwrap_or(0);
    let cache_creation = raw
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cache_creation_tokens)
        .map(|n| u64::try_from(n).unwrap_or(0));
    let hourly = hourly(raw.prompt_tokens_details.as_ref(), lasting);
    let cache_read = raw
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .map(|n| u64::try_from(n).unwrap_or(0));
    let dollars = match billing {
        Billing::FlatRate => Some(0.0),
        Billing::Metered(Prices::Stated) => stated,
        // No table has the fee for a search.
        Billing::Metered(_) if searched => None,
        Billing::Metered(prices) => super::pricing::price(model, prices).and_then(|pricing| {
            pricing.dollars(
                input,
                output,
                cache_creation.unwrap_or(0),
                hourly,
                cache_read.unwrap_or(0),
            )
        }),
    };
    Usage {
        input,
        output,
        cache_creation,
        cache_read,
        dollars: dollars.unwrap_or_default(),
        unmetered: !billing.metered(),
        unreported: 0,
        unpriced: u32::from(dollars.is_none()),
        searched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Account, Login};
    use genai::chat::CacheCreationDetails;

    fn spent(input: u64, dollars: f64, cache_read: Option<u64>) -> Usage {
        Usage {
            input,
            cache_read,
            dollars,
            ..Usage::default()
        }
    }

    #[test]
    fn a_sum_keeps_each_fact_in_either_order() {
        let paid = spent(100, 0.0364, Some(7));
        let subscription = Usage {
            unmetered: true,
            ..spent(50, 0.0, None)
        };
        for mut total in [paid + subscription, subscription + paid] {
            assert_eq!((total.input, total.cache_read), (150, Some(7)));
            assert_eq!(total.cache_creation, None);
            assert_eq!(total.parts().cost, "$0.0364 + subscription");
            assert_eq!(total.measured_input(), Some(150));
            total += Usage::unreported(false);
            assert_eq!(total.parts().cost, "$0.0364 + subscription (usage unknown)");
            assert_eq!((total.unreported, total.input), (1, 150));
            assert_eq!(total.measured_input(), None);
        }
        let twice = paid + paid;
        assert_eq!(twice.parts().cost, "$0.0728");
        assert_eq!(twice.cache_read, Some(14));
        assert_eq!((subscription + subscription).parts().cost, "subscription");
    }

    #[test]
    fn a_model_without_a_known_rate_costs_a_dash() {
        let raw = genai::chat::Usage {
            prompt_tokens: Some(100),
            completion_tokens: Some(20),
            ..Default::default()
        };
        let unpriced = usage_from(
            "unpriced-fixture",
            &raw,
            Billing::Metered(Prices::Catalog),
            false,
            false,
            None,
        );
        for usage in [Usage::default(), unpriced] {
            assert_eq!(usage.parts().cost, "—");
            assert_eq!(usage.parts().cache, None);
        }
        let priced = spent(100, 0.01, None);
        assert_eq!(priced.exact_dollars(), Some(0.01));
        let total = priced + unpriced;
        assert_eq!(total.parts().cost, "$0.0100 + ?");
        assert_eq!(
            (unpriced.exact_dollars(), total.exact_dollars()),
            (None, None)
        );
        assert_eq!(total.measured_input(), Some(200));
    }

    #[test]
    fn the_report_says_what_was_written_for_an_hour_else_the_request_does() {
        let lives = |ephemeral_5m_tokens, ephemeral_1h_tokens| CacheCreationDetails {
            ephemeral_5m_tokens,
            ephemeral_1h_tokens,
        };
        for (told, lasting, expected) in [
            (None, true, 300),
            (None, false, 0),
            (Some(lives(Some(200), Some(100))), true, 100),
            (Some(lives(Some(300), None)), true, 0),
        ] {
            let details = PromptTokensDetails {
                cache_creation_tokens: Some(300),
                cache_creation_details: told.clone(),
                ..Default::default()
            };
            assert_eq!(hourly(Some(&details), lasting), expected, "{told:?}");
        }
        assert_eq!(hourly(None, true), 0);
    }

    #[test]
    fn a_subscriptions_turns_report_tokens_but_never_a_cost() {
        let raw = genai::chat::Usage {
            prompt_tokens: Some(1_000),
            completion_tokens: Some(50),
            ..Default::default()
        };
        for (service, metered) in [
            (Login::Codex.service(), false),
            (Account::built_in("opencode-go").service, false),
            (Account::built_in("anthropic").service, true),
        ] {
            let usage = usage_from("m", &raw, service.billing, false, false, None);
            assert_eq!(usage.parts().input, "1000");
            assert_eq!(usage.parts().cost == "subscription", !metered);
        }
    }
}
