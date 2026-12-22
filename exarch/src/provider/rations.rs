//! What is known of each account's allowance, shared by every agent and
//! frontend in the process: the last reading of its meter, and the instants
//! refusals said it is held until — the whole account for a spent allowance,
//! one model for a rate. Fed on the one road every request
//! travels, `Provider::complete`; read by the ration gauge and by `/limits`.

use super::allowance::{Allowance, Scope};
use super::retry::Recovery;
use super::{Account, AccountId, Limit, Meter, ProviderError, Refusal, StepOut};
use crate::latch::Latch;
use ral_core::sync::LockExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_mins(2);

#[derive(Default)]
pub struct Rations {
    accounts: Mutex<HashMap<AccountId, Standing>>,
}

#[derive(Default)]
struct Standing {
    /// The last reading, whole; empty until one lands.
    reading: Vec<Allowance>,
    /// When the last read was spawned.
    asked: Option<Instant>,
    /// Until when the plan's allowance is spent: every model is held.
    allowance_until: Option<jiff::Timestamp>,
    /// Until when each model's rate is spent: that model alone is held.
    rate_until: HashMap<String, jiff::Timestamp>,
    /// The user's latches, one per window: a rung is told once per account,
    /// by whichever agent climbs it first.
    told: HashMap<Scope, Latch>,
}

impl Standing {
    /// The refusal a request for `model` meets unsent: the later hold on it,
    /// when that lies past what the retry loop waits in place. A nearer one is
    /// let through, for the provider's own refusal to be waited out there.
    fn hold(&self, account: &Account, model: &str, now: jiff::Timestamp) -> Option<Refusal> {
        let (limit, until) = [
            (Limit::Allowance, self.allowance_until),
            (Limit::Rate, self.rate_until.get(model).copied()),
        ]
        .into_iter()
        .filter_map(|(limit, until)| Some((limit, until?)))
        .max_by_key(|&(_, until)| until)?;
        let refusal = Refusal::held(
            limit,
            Some(until),
            now,
            account.service.name.as_str(),
            model,
        );
        matches!(refusal.recovery(), Recovery::Deferred(_)).then_some(refusal)
    }
}

impl Rations {
    /// A deferred hold refuses the model without submitting an attempt.
    pub(super) fn check(&self, account: &Account, model: &str) -> Result<(), ProviderError> {
        self.with(&account.id, |standing| {
            standing
                .hold(account, model, jiff::Timestamp::now())
                .map_or(Ok(()), |refusal| Err(ProviderError::Refused(refusal)))
        })
    }

    /// After the first admitted attempt, read the account's meter if due.
    pub(super) fn meter(
        self: &Arc<Self>,
        account: &Account,
        read: impl FnOnce() -> Result<Vec<Allowance>, String> + Send + 'static,
    ) {
        let due = self.with(&account.id, |standing| {
            let due = !matches!(account.service.meter, Meter::Unpublished)
                && standing.asked.is_none_or(|at| at.elapsed() >= INTERVAL);
            if due {
                standing.asked = Some(Instant::now());
            }
            due
        });
        if due {
            let (rations, id) = (Arc::clone(self), account.id.clone());
            std::thread::spawn(move || {
                if let Ok(reading) = read() {
                    rations.land(&id, reading);
                }
            });
        }
    }

    /// After a request: a refusal's reset is kept, the later of old and new,
    /// on the scope of what it says ran out.
    pub(crate) fn settle(
        &self,
        account: &AccountId,
        model: &str,
        outcome: &Result<StepOut, ProviderError>,
    ) {
        if let Err(ProviderError::Refused(Refusal {
            limit,
            resets_at: Some(at),
            ..
        })) = outcome
        {
            self.with(account, |standing| match limit {
                Limit::Allowance => {
                    standing.allowance_until = standing.allowance_until.max(Some(*at));
                }
                Limit::Rate => {
                    let held = standing.rate_until.entry(model.to_string()).or_insert(*at);
                    *held = (*held).max(*at);
                }
            });
        }
    }

    /// The last reading of `account`; empty until one lands.
    pub fn reading(&self, account: &AccountId) -> Vec<Allowance> {
        self.accounts
            .lock_ignore_poison()
            .get(account)
            .map_or_default(|standing| standing.reading.clone())
    }

    /// The windows of `account`'s last reading that newly reach a rung of
    /// `ladder`, climbed on latches every agent on the account shares.
    pub(crate) fn climb(&self, account: &AccountId, ladder: &[u32]) -> Vec<Allowance> {
        self.with(account, |standing| {
            let Standing { reading, told, .. } = standing;
            reading
                .iter()
                .filter(|a| {
                    a.percent()
                        .and_then(|pct| told.entry(a.scope).or_default().climb(ladder, pct))
                        .is_some()
                })
                .cloned()
                .collect()
        })
    }

    /// A reading that landed, from a spawned read or a survey.
    pub(super) fn land(&self, account: &AccountId, reading: Vec<Allowance>) {
        self.with(account, |standing| standing.reading = reading);
    }

    /// `f` on `account`'s standing, the map locked for exactly that call.
    fn with<R>(&self, account: &AccountId, f: impl FnOnce(&mut Standing) -> R) -> R {
        f(self
            .accounts
            .lock_ignore_poison()
            .entry(account.clone())
            .or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::allowance::Consumption;
    use ral_core::test_helper::eventually;
    use std::sync::mpsc::{self, TryRecvError};

    fn reading(fraction: f64) -> Vec<Allowance> {
        vec![Allowance {
            scope: Scope::Window(None),
            used: Consumption::Fraction(fraction),
            resets_at: None,
        }]
    }

    fn refused(limit: Limit, resets_at: jiff::Timestamp) -> Result<StepOut, ProviderError> {
        Err(ProviderError::Refused(Refusal {
            resets_at: Some(resets_at),
            ..Refusal::for_test(limit, None)
        }))
    }

    /// An allowance holds every model, a rate its own alone; a hold the loop
    /// would wait out in place, or one already past, lets the request through.
    #[test]
    fn a_hold_refuses_what_ran_out_while_its_reset_is_deferred() {
        let account = Account::built_in("anthropic");
        let admit = |limit, resets_at, model: &str| {
            let rations = Rations::default();
            rations.settle(&account.id, "a", &refused(limit, resets_at));
            rations.check(&account, model)
        };
        let now = jiff::Timestamp::now();
        let hour = now + Duration::from_hours(1);
        let Err(ProviderError::Refused(refusal)) = admit(Limit::Allowance, hour, "b") else {
            panic!("an allowance holds every model");
        };
        let sent_nothing = format!(
            "request to service {:?} for model \"b\" was not sent because of an earlier limit",
            account.service.name.as_str()
        );
        assert_eq!(refusal.cause.message, sent_nothing);
        assert!(admit(Limit::Rate, hour, "a").is_err());
        assert!(admit(Limit::Rate, hour, "b").is_ok());
        assert!(admit(Limit::Allowance, now + Duration::from_secs(10), "a").is_ok());
        assert!(admit(Limit::Allowance, now - Duration::from_secs(1), "a").is_ok());
    }

    #[test]
    fn settle_keeps_the_later_of_two_instants_per_scope() {
        let rations = Rations::default();
        let account = Account::built_in("anthropic");
        let hour = |n| jiff::Timestamp::UNIX_EPOCH + Duration::from_hours(n);
        for (limit, at) in [
            (Limit::Allowance, 2),
            (Limit::Allowance, 1),
            (Limit::Rate, 2),
            (Limit::Rate, 1),
            (Limit::Rate, 3),
        ] {
            rations.settle(&account.id, "a", &refused(limit, hour(at)));
        }
        rations.with(&account.id, |standing| {
            assert_eq!(standing.allowance_until, Some(hour(2)));
            assert_eq!(standing.rate_until.get("a"), Some(&hour(3)));
            assert_eq!(standing.rate_until.get("b"), None);
        });
    }

    #[test]
    fn a_rung_is_climbed_once_per_account() {
        let rations = Rations::default();
        let account = Account::built_in("openrouter").id;
        let ladder = [50, 75, 90, 95];
        for (used, climbed) in [(0.2, false), (0.8, true), (0.8, false), (0.95, true)] {
            rations.land(&account, reading(used));
            let expected = if climbed { reading(used) } else { vec![] };
            assert_eq!(rations.climb(&account, &ladder), expected);
        }
    }

    #[test]
    fn an_account_is_read_once_per_interval_and_a_failure_changes_nothing() {
        let account = Account::built_in("openrouter");
        let rations = Arc::new(Rations::default());
        rations.meter(&account, || Ok(reading(0.5)));
        let within = Duration::from_secs(5);
        let landed = || (rations.reading(&account.id) == reading(0.5)).then_some(());
        eventually(within, landed).expect("the reading lands");
        let (ask, asked) = mpsc::channel();
        let read = move || {
            ask.send(()).unwrap();
            Err("network is down".into())
        };
        rations.meter(&account, read.clone());
        assert!(matches!(asked.try_recv(), Err(TryRecvError::Empty)));

        let rations = Arc::new(Rations::default());
        rations.land(&account.id, reading(0.5));
        rations.meter(&account, read);
        asked.recv_timeout(within).expect("a read is due");
        let returned = || (Arc::strong_count(&rations) == 1).then_some(());
        eventually(within, returned).expect("the read returns");
        assert_eq!(rations.reading(&account.id), reading(0.5));
    }
}
