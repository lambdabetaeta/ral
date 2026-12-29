//! Provider-reported usage windows and scoped spending budgets.
//!
//! Plain data — no provider trace, no network, no rendering beyond the one
//! row each allowance draws.

mod meters;

use crate::clock::{self, hms};
use crate::provider::credential::Credential;
use crate::provider::identity::{Account, Meter, label};
use crate::provider::{Admission, Pool};
use jiff::Timestamp;
use ral_core::text::plural;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// One allowance, in the scope and period the provider reports.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowance {
    pub scope: Scope,
    pub used: Consumption,
    /// Absolute. A provider reporting a *relative* reset is converted at
    /// parse, not at render: a reading may sit on a channel between the two,
    /// and a relative figure would quietly age.
    pub resets_at: Option<Timestamp>,
}

/// Calendar budgets and server-defined windows are different periods.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, strum::IntoStaticStr)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum BudgetReset {
    Daily,
    Weekly,
    Monthly,
}

/// How much of an allowance is gone. Two arms because two disclosures exist:
/// some providers publish a proportion and keep the denominator to themselves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consumption {
    /// A proportion, `0.0..=1.0`. The denominator is undisclosed, not one.
    Fraction(f64),
    /// Money spent and its cap, in cents, so that the figures stay exact.
    Spent { cents: u64, cap: Option<u64> },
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
            Consumption::Spent {
                cents,
                cap: Some(cap),
            } => {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "a display proportion; a purse this large has no exact f64 need"
                )]
                let ratio = if cap == 0 {
                    1.0
                } else {
                    cents as f64 / cap as f64
                };
                Some(ratio)
            }
            Consumption::Spent { cap: None, .. } => None,
        }
    }

    /// The window and, while it is still ahead, its reset, as the row's label.
    pub fn label_at(&self, now: Timestamp) -> String {
        let window_part = match self.scope {
            Scope::Window(window) => window.map_or_else(|| "usage window".into(), window_words),
            Scope::Budget { kind, reset } => format!(
                "{} budget · {}",
                kind.label(),
                reset.map_or("lifetime", Into::into)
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

    /// The figure as plain text: the money, or the percentage.
    pub fn figure_text(&self) -> String {
        match &self.used {
            &Consumption::Spent { cents, cap } => {
                let used = dollars(cents);
                match cap {
                    Some(cap) => {
                        let left = dollars(cap.saturating_sub(cents));
                        format!("{used} used / {} · {left} remaining", dollars(cap))
                    }
                    None => format!("{used} used · no published cap · account balance unknown"),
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

/// Cents as the amount a human reads.
fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// Read `meter` under `credential`. `Ok(vec![])` means the service meters nothing.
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

/// Run `read` on each of `accounts` concurrently, and block until all have
/// reported: in the accounts' order, each one's label with its allowances or why
/// they could not be read.
///
/// No cache: a TTL would hand `/limits` a stale number just when it is doubted.
pub fn survey(
    accounts: &[Account],
    read: impl Fn(&Account, &Credential) -> Result<Vec<Allowance>, String> + Sync,
) -> Vec<(String, Result<Vec<Allowance>, String>)> {
    let fetch = |account: &Account| {
        let credential = account.credential().ok_or("no resolved credential")?;
        let started = Instant::now();
        let reading = read(account, &credential)?;
        credential.answer(started, reading.clone());
        Ok(reading)
    };
    std::thread::scope(|scope| {
        // Collected, so that all are running before any is joined.
        let fetches: Vec<_> = accounts
            .iter()
            .map(|account| scope.spawn(|| fetch(account)))
            .collect();
        accounts
            .iter()
            .zip(fetches)
            .map(|(account, fetched)| {
                let reading = fetched.join();
                let reading = reading.unwrap_or_else(|_| Err("no reading arrived".into()));
                (label(account, accounts), reading)
            })
            .collect()
    })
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
        let spent = |cents, cap| Consumption::Spent { cents, cap };
        for (used, fraction, percent) in [
            (Consumption::Fraction(0.42), Some(0.42), Some(42)),
            (Consumption::Fraction(0.004), Some(0.004), Some(1)),
            (Consumption::Fraction(0.0), Some(0.0), Some(0)),
            (spent(30, Some(100)), Some(0.3), Some(30)),
            (spent(30, None), None, None),
            (spent(0, Some(0)), Some(1.0), Some(100)),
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
        let readings = survey(&accounts, by_name);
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
        assert_eq!(*loaded, Ok(expected));
        assert_eq!(*unmetered, Ok(vec![]));
        assert_eq!(*failing, Err("network is down".into()));
    }
}
