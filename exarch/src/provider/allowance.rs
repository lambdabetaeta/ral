//! What a provider discloses about how much of an account's entitlement is
//! left: a server-defined usage window or a scoped spending budget.
//!
//! Plain data — no provider trace, no network, no rendering beyond the one
//! row each allowance draws.

mod meters;

use crate::clock::{self, hms};
use crate::provider::credential::Credential;
use crate::provider::identity::{Account, AccountId, Meter, label};
use crate::provider::listing::Fetches;
use crate::provider::{Admission, Pool};
use jiff::Timestamp;
use ral_core::text::plural;
use std::collections::BTreeMap;
use std::time::Duration;

/// One allowance, in the scope and period the provider reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Allowance {
    pub scope: Scope,
    pub used: Consumption,
    /// Absolute. A provider reporting a *relative* reset is converted at
    /// parse, not at render: a reading may sit on a channel between the two,
    /// and a relative figure would quietly age.
    pub resets_at: Option<Timestamp>,
}

/// Calendar budgets and server-defined windows are different periods.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Window(Option<Duration>),
    Budget {
        kind: BudgetKind,
        reset: Option<BudgetReset>,
    },
}

impl Scope {
    pub fn renews(self) -> bool {
        matches!(
            self,
            Self::Window(Some(_)) | Self::Budget { reset: Some(_), .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
pub enum BudgetKind {
    #[serde(rename = "key_limit")]
    Key,
    #[serde(rename = "workspace")]
    Workspace,
    #[serde(rename = "member")]
    Member,
    #[serde(rename = "api_key")]
    KeyGuardrail,
    #[serde(rename = "workspace_default_member")]
    WorkspaceMember,
    #[serde(rename = "workspace_default_key")]
    WorkspaceKey,
    #[serde(other)]
    Other,
}

impl BudgetKind {
    fn label(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Workspace => "workspace",
            Self::Member => "member guardrail",
            Self::KeyGuardrail => "key guardrail",
            Self::WorkspaceMember => "workspace member guardrail",
            Self::WorkspaceKey => "workspace key guardrail",
            Self::Other => "effective",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BudgetReset {
    Daily,
    Weekly,
    Monthly,
}

impl BudgetReset {
    fn label(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }
}

/// How much of an allowance is gone. Two arms because two disclosures exist:
/// some providers publish a proportion and keep the denominator to themselves.
#[derive(Clone, Debug, PartialEq)]
pub enum Consumption {
    /// A proportion, `0.0..=1.0`. The denominator is undisclosed, not one.
    Fraction(f64),
    /// Both sides, in the [`Unit`]'s own smallest indivisible amount.
    Counted {
        used: u64,
        limit: Option<u64>,
        unit: Unit,
    },
}

/// What a [`Consumption::Counted`] counts.
///
/// Money counts in cents, so a purse reporting $12.40 is `1240`: the scale is
/// a fact about the unit, which keeps the count exact and the figures the
/// provider's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Requests,
    Tokens,
    Dollars,
}

impl Allowance {
    /// The share consumed as the whole percentage the card shows, `None` when
    /// the provider disclosed no bound. A nonzero share never rounds to `0`: a
    /// bar reading empty when the ration has started is a lie the user acts on.
    pub fn percent(&self) -> Option<u32> {
        let share = self.fraction()?.clamp(0.0, 1.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0.0..=100.0"
        )]
        let percent = (share * 100.0).round() as u32;
        Some(if share > 0.0 { percent.max(1) } else { percent })
    }

    fn fraction(&self) -> Option<f64> {
        match self.used {
            Consumption::Fraction(f) => Some(f),
            Consumption::Counted {
                used,
                limit: Some(limit),
                ..
            } => {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "a display proportion; a used/limit count this large has no exact f64 need"
                )]
                let ratio = if limit == 0 {
                    1.0
                } else {
                    used as f64 / limit as f64
                };
                Some(ratio)
            }
            Consumption::Counted { limit: None, .. } => None,
        }
    }

    /// The window and, while it is still ahead, its reset, as the row's label.
    pub fn label_at(&self, now: Timestamp) -> String {
        let window_part = match self.scope {
            Scope::Window(window) => window.map_or_else(|| "usage window".into(), window_words),
            Scope::Budget { kind, reset } => format!(
                "{} budget · {}",
                kind.label(),
                reset.map_or("lifetime", BudgetReset::label)
            ),
        };
        let reset_part = self
            .resets_at
            .filter(|&r| r > now)
            .map(|r| format!("resets in {}", hms(clock::until(r, now).as_secs())));
        match reset_part {
            Some(rp) => format!("{window_part} · {rp}"),
            None => window_part,
        }
    }

    pub fn label(&self) -> String {
        self.label_at(Timestamp::now())
    }

    /// The figure as plain text: the counted form, or the percentage.
    pub fn figure_text(&self) -> String {
        match &self.used {
            Consumption::Counted { used, limit, unit } => {
                let figures = inline_text(*used, *limit, *unit);
                if limit.is_none() && matches!(self.scope, Scope::Budget { .. }) {
                    format!("{figures} · account balance unknown")
                } else {
                    figures
                }
            }
            Consumption::Fraction(_) => format!("{}% used", self.percent().unwrap_or_default()),
        }
    }
}

/// `5 hours`, `7 days`, `30 minutes` — the largest whole unit that divides
/// the duration, singular at 1. Never a provider-supplied string.
fn window_words(d: Duration) -> String {
    let secs = d.as_secs();
    if secs.is_multiple_of(86400) {
        plural(secs / 86400, "day")
    } else if secs.is_multiple_of(3600) {
        plural(secs / 3600, "hour")
    } else if secs.is_multiple_of(60) {
        plural(secs / 60, "minute")
    } else {
        plural(secs, "second")
    }
}

/// Preserve disclosed counts, even when a proportion is available.
fn inline_text(used: u64, limit: Option<u64>, unit: Unit) -> String {
    let used_text = match unit {
        Unit::Dollars => format!("{} used", dollars(used)),
        Unit::Requests => format!("{used} requests"),
        Unit::Tokens => format!("{used} tokens"),
    };
    match limit {
        None => format!("{used_text} · no published cap"),
        Some(limit) => {
            let limit_text = match unit {
                Unit::Dollars => dollars(limit),
                Unit::Requests | Unit::Tokens => limit.to_string(),
            };
            let remaining = limit.saturating_sub(used);
            let remaining_text = match unit {
                Unit::Dollars => dollars(remaining),
                Unit::Requests | Unit::Tokens => remaining.to_string(),
            };
            format!("{used_text} / {limit_text} · {remaining_text} remaining")
        }
    }
}

/// Cents as the amount a human reads.
fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// One account's reading of its own service: the allowances it disclosed, an
/// explicit statement that the service publishes nothing to ration, or why
/// the reading failed.
pub enum Reading {
    Allowances(Vec<Allowance>),
    Unmetered,
    Failed(String),
}

/// What `meter` reads under `credential`. `Ok(vec![])` is a genuine answer: a
/// service that meters nothing.
///
/// # Errors
/// A sentence saying what went wrong; the caller says for whom.
pub(crate) fn read(
    engine: &Pool,
    meter: Meter,
    credential: &Credential,
    admit: &Admission,
) -> Result<Vec<Allowance>, String> {
    match meter {
        Meter::Unpublished => Ok(Vec::new()),
        Meter::Codex => meters::codex::read(engine, credential, admit),
        Meter::OpenRouterBudget => meters::openrouter::read(engine, credential, admit),
    }
}

/// Every available account's ration, fetched concurrently.
///
/// There is no cache and no TTL for the card: a reading is an instantaneous
/// fact about a rolling window, and a TTL would hand the user a stale number
/// in exactly the situation where they typed `/limits` because they suspected
/// one. Each reading is landed on its credential as well, where it goes on
/// being useful.
pub struct Survey {
    fetches: Fetches<AccountId, Vec<Allowance>>,
    /// Computed at [`Self::open`], on the caller's thread, from the full
    /// account set — [`label`] needs the set, and the set must not
    /// cross to a background thread piecemeal.
    labels: Vec<(AccountId, String)>,
}

impl Survey {
    /// Start `read` on each of `accounts`, each on its own thread.
    pub fn open(
        accounts: &[Account],
        read: impl Fn(&Account, &Credential) -> Result<Vec<Allowance>, String> + Clone + Send + 'static,
    ) -> Self {
        let labels = accounts
            .iter()
            .map(|account| (account.id.clone(), label(account, accounts)))
            .collect();
        let fetches = Fetches::new();
        for account in accounts {
            let (read, account) = (read.clone(), account.clone());
            fetches.spawn(account.id.clone(), move || {
                let credential = account.credential().ok_or("no resolved credential")?;
                let reading = read(&account, &credential)?;
                credential.answer(reading.clone());
                Ok(reading)
            });
        }
        Self { fetches, labels }
    }

    /// Block until every fetch has reported, then hand back the readings in
    /// the accounts' order. Called on the survey thread, never the UI thread.
    pub fn settle(self) -> Vec<(String, Reading)> {
        let mut results: BTreeMap<AccountId, Result<Vec<Allowance>, String>> =
            self.fetches.settle().into_iter().collect();
        // Sorted back into the accounts' order — the fetches' arrival order is
        // not a fact anyone should read anything into.
        self.labels
            .into_iter()
            .map(|(id, label)| {
                let reading = match results.remove(&id) {
                    Some(Ok(allowances)) if allowances.is_empty() => Reading::Unmetered,
                    Some(Ok(allowances)) => Reading::Allowances(allowances),
                    Some(Err(reason)) => Reading::Failed(reason),
                    None => Reading::Failed("no reading arrived".to_string()),
                };
                (label, reading)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Limit, ProviderError, Refusal};

    fn windowed(used: Consumption, resets_at: Option<Timestamp>) -> Allowance {
        Allowance {
            scope: Scope::Window(Some(Duration::from_hours(5))),
            used,
            resets_at,
        }
    }

    #[test]
    fn a_reading_is_a_fraction_of_its_cap_and_never_rounds_use_to_nothing() {
        let counted = |used, limit| Consumption::Counted {
            used,
            limit,
            unit: Unit::Requests,
        };
        for (used, fraction, percent) in [
            (Consumption::Fraction(0.42), Some(0.42), Some(42)),
            (Consumption::Fraction(0.004), Some(0.004), Some(1)),
            (Consumption::Fraction(0.0), Some(0.0), Some(0)),
            (counted(30, Some(100)), Some(0.3), Some(30)),
            (counted(30, None), None, None),
            (counted(0, Some(0)), Some(1.0), Some(100)),
        ] {
            let allowance = windowed(used, None);
            assert_eq!(allowance.fraction(), fraction);
            assert_eq!(allowance.percent(), percent);
        }
    }

    #[test]
    fn a_label_states_the_window_and_a_reset_still_to_come() {
        let now = Timestamp::from_second(1_000_000).unwrap();
        let used = || Consumption::Fraction(0.1);
        for (resets_at, label) in [
            (
                Some(now + Duration::from_mins(62)),
                "5 hours · resets in 1h 02m",
            ),
            (Some(now - Duration::from_secs(10)), "5 hours"),
            (None, "5 hours"),
        ] {
            assert_eq!(windowed(used(), resets_at).label_at(now), label);
        }
        let unnamed = Allowance {
            scope: Scope::Window(None),
            ..windowed(used(), None)
        };
        assert_eq!(unnamed.label_at(now), "usage window");
    }

    fn by_name(account: &Account, _: &Credential) -> Result<Vec<Allowance>, String> {
        match &*account.handle {
            "loaded" => Ok(vec![windowed(Consumption::Fraction(0.5), None)]),
            "unmetered" => Ok(vec![]),
            _ => Err("network is down".into()),
        }
    }

    #[test]
    fn a_survey_reads_every_account_in_order_and_records_what_it_read() {
        let accounts = ["loaded", "unmetered", "failing"].map(Account::declared);
        for account in &accounts {
            account.save("sk-fixture".into());
        }
        let loaded = accounts[0].credential().unwrap();
        let spent = Refusal::for_test(Limit::Allowance, Some(Duration::from_hours(1)));
        loaded.settle("m", &ProviderError::Refused(spent));
        assert!(loaded.check("loaded", "m").is_err());
        let readings = Survey::open(&accounts, by_name).settle();
        let expected = vec![windowed(Consumption::Fraction(0.5), None)];
        assert_eq!(loaded.reading(), expected);
        assert!(loaded.check("loaded", "m").is_ok());
        let labels: Vec<_> = readings.iter().map(|(label, _)| label.clone()).collect();
        assert_eq!(
            labels,
            accounts.each_ref().map(|account| label(account, &accounts))
        );
        let [(_, loaded), (_, unmetered), (_, failing)] = &readings[..] else {
            panic!("one reading for each account")
        };
        assert!(matches!(loaded, Reading::Allowances(rows) if *rows == expected));
        assert!(matches!(unmetered, Reading::Unmetered));
        assert!(matches!(failing, Reading::Failed(why) if why == "network is down"));
    }
}
