//! Agents and frontends share each credential's listing, meter reading, and holds.
//! [`super::Provider::complete`] updates readings and holds. An exhausted allowance
//! holds all models; a rate limit holds one. The ration gauge and `/limits` read them.

use super::allowance::{Allowance, Scope};
use super::credential::Credential;
use super::models::CacheEntry;
use super::{Limit, Meter, ProviderError, Refusal};
use crate::latch::Latch;
use ral_core::sync::LockExt;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_mins(2);

#[derive(Debug, Default)]
pub(super) struct AccountReading {
    /// Latest model listing.
    pub(super) listing: Option<CacheEntry>,
    /// The last reading, whole; empty until one lands.
    reading: Vec<Allowance>,
    /// When the last read was spawned.
    asked: Option<Instant>,
    /// Until when the plan's allowance is spent: every model is held.
    allowance_until: Option<jiff::Timestamp>,
    /// When the reading, or the refusal, that last set those two began.
    as_of: Option<Instant>,
    /// Until when each model's rate is spent: that model alone is held.
    rate_until: HashMap<String, jiff::Timestamp>,
    /// The user's latches, one per window: a rung is told once per credential,
    /// by whichever agent climbs it first.
    told: HashMap<Scope, Latch>,
}

impl AccountReading {
    /// Take on `reading`, unless what is known began after `started`; whether it was taken.
    fn take(&mut self, started: Instant, reading: Vec<Allowance>) -> bool {
        let newest = self.as_of <= Some(started);
        if newest {
            (self.reading, self.as_of) = (reading, Some(started));
        }
        newest
    }

    /// The refusal a request for `model` meets unsent: the later hold on it,
    /// when that lies past what the retry loop waits in place. A nearer one is
    /// let through, for the provider's own refusal to be waited out there.
    fn hold(&self, service: &str, model: &str, now: jiff::Timestamp) -> Option<Refusal> {
        let (limit, until) = [
            (Limit::Allowance, self.allowance_until),
            (Limit::Rate, self.rate_until.get(model).copied()),
        ]
        .into_iter()
        .filter_map(|(limit, until)| Some((limit, until?)))
        .max_by_key(|&(_, until)| until)?;
        let refusal = Refusal::held(limit, Some(until), now, service, model);
        refusal.deferred().is_some().then_some(refusal)
    }
}

impl Credential {
    /// A deferred hold refuses the model without submitting an attempt.
    pub(super) fn check(&self, service: &str, model: &str) -> Result<(), ProviderError> {
        self.account_reading(|said| {
            said.hold(service, model, jiff::Timestamp::now())
                .map_or(Ok(()), |refusal| Err(ProviderError::Refused(refusal)))
        })
    }

    /// Read the meter if due, landing the reading on this credential.
    pub(super) fn meter(
        self: &Arc<Self>,
        meter: Meter,
        read: impl FnOnce(&Self) -> Result<Vec<Allowance>, String> + Send + 'static,
    ) {
        let due = self.account_reading(|said| {
            let due = !matches!(meter, Meter::Unpublished)
                && said.asked.is_none_or(|at| at.elapsed() >= INTERVAL);
            if due {
                said.asked = Some(Instant::now());
            }
            due
        });
        if due {
            let credential = Arc::clone(self);
            // Refused a thread, this reading is left out until the next is due.
            let _ = std::thread::Builder::new().spawn(move || {
                let started = Instant::now();
                if let Ok(reading) = read(&credential) {
                    credential.land(started, reading);
                }
            });
        }
    }

    /// After an attempt failed: a refusal's reset is kept, the later of old and
    /// new, on the scope of what it says ran out.
    pub(super) fn settle(&self, model: &str, error: &ProviderError) {
        if let ProviderError::Refused(Refusal {
            limit,
            resets_at: Some(at),
            ..
        }) = error
        {
            self.account_reading(|said| match limit {
                Limit::Allowance => {
                    said.allowance_until = said.allowance_until.max(Some(*at));
                    said.as_of = Some(Instant::now());
                }
                Limit::Rate => {
                    let held = said.rate_until.entry(model.to_string()).or_insert(*at);
                    *held = (*held).max(*at);
                }
            });
        }
    }

    /// The last reading; empty until one lands.
    pub(super) fn reading(&self) -> Vec<Allowance> {
        self.account_reading(|said| said.reading.clone())
    }

    /// The windows of the last reading that newly reach a rung of `ladder`,
    /// climbed on latches every agent asking with this credential shares.
    pub(super) fn climb(&self, ladder: &[u32]) -> Vec<Allowance> {
        self.account_reading(|said| {
            let AccountReading { reading, told, .. } = said;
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

    /// A reading a person asked for, begun at `started`. Unless a window of it is
    /// full, what was spent has been refilled, so the allowance holds nobody.
    pub(super) fn answer(&self, started: Instant, reading: Vec<Allowance>) {
        let refilled = reading.iter().all(|a| a.percent() != Some(100));
        self.account_reading(|said| {
            if said.take(started, reading) && refilled {
                said.allowance_until = None;
            }
        });
    }

    /// A reading that landed. It may be older than a hold, so it lifts none.
    pub(super) fn land(&self, started: Instant, reading: Vec<Allowance>) {
        self.account_reading(|said| said.take(started, reading));
    }

    /// `f` on what has been said, locked for exactly that call.
    pub(super) fn account_reading<R>(&self, f: impl FnOnce(&mut AccountReading) -> R) -> R {
        f(&mut self.account_reading.lock_ignore_poison())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::allowance::Consumption;
    use crate::provider::credential::Kind;
    use crate::provider::fixture::{Peer, greet};
    use crate::provider::{Account, EXECUTOR, Pool};
    use ral_core::test_helper::eventually;
    use std::sync::mpsc::{self, TryRecvError};

    fn reading(fraction: f64) -> Vec<Allowance> {
        vec![Allowance {
            scope: Scope::Window(None),
            used: Consumption::Fraction(fraction),
            resets_at: None,
        }]
    }

    fn credential() -> Arc<Credential> {
        Credential::of(Kind::Keyless)
    }

    fn refused(limit: Limit, resets_at: jiff::Timestamp) -> ProviderError {
        ProviderError::Refused(Refusal {
            resets_at: Some(resets_at),
            ..Refusal::for_test(limit, None)
        })
    }

    /// An allowance holds every model, a rate its own alone; a hold the loop
    /// would wait out in place, or one already past, lets the request through.
    #[test]
    fn a_hold_refuses_what_ran_out_while_its_reset_is_deferred() {
        let admit = |limit, resets_at, model: &str| {
            let credential = credential();
            credential.settle("a", &refused(limit, resets_at));
            credential.check("anthropic", model)
        };
        let now = jiff::Timestamp::now();
        let hour = now + Duration::from_hours(1);
        let Err(ProviderError::Refused(refusal)) = admit(Limit::Allowance, hour, "b") else {
            panic!("an allowance holds every model");
        };
        assert_eq!(
            refusal.cause.message,
            r#"request to service "anthropic" for model "b" was not sent because of an earlier limit"#
        );
        assert!(admit(Limit::Rate, hour, "a").is_err());
        assert!(admit(Limit::Rate, hour, "b").is_ok());
        assert!(admit(Limit::Allowance, now + Duration::from_secs(10), "a").is_ok());
        assert!(admit(Limit::Allowance, now - Duration::from_secs(1), "a").is_ok());
    }

    #[test]
    fn settle_keeps_the_later_of_two_instants_per_scope() {
        let credential = credential();
        let hour = |n| jiff::Timestamp::UNIX_EPOCH + Duration::from_hours(n);
        for (limit, at) in [
            (Limit::Allowance, 2),
            (Limit::Allowance, 1),
            (Limit::Rate, 2),
            (Limit::Rate, 1),
            (Limit::Rate, 3),
        ] {
            credential.settle("a", &refused(limit, hour(at)));
        }
        credential.account_reading(|said| {
            assert_eq!(said.allowance_until, Some(hour(2)));
            assert_eq!(said.rate_until.get("a"), Some(&hour(3)));
            assert_eq!(said.rate_until.get("b"), None);
        });
    }

    #[test]
    fn a_reading_asked_for_lifts_a_spent_allowance_and_no_rate() {
        let hour = jiff::Timestamp::now() + Duration::from_hours(1);
        for (limit, asked, held) in [
            (Limit::Allowance, reading(1.0), true),
            (Limit::Allowance, reading(0.5), false),
            (Limit::Allowance, vec![], false),
            (Limit::Rate, reading(0.5), true),
        ] {
            let credential = credential();
            credential.settle("m", &refused(limit, hour));
            credential.land(Instant::now(), asked.clone());
            assert!(credential.check("s", "m").is_err());
            credential.answer(Instant::now(), asked);
            assert_eq!(credential.check("s", "m").is_err(), held);
        }
    }

    #[test]
    fn an_older_reading_replaces_nothing_newer_and_lifts_no_newer_refusal() {
        let credential = credential();
        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        let hour = jiff::Timestamp::now() + Duration::from_hours(1);
        credential.settle("m", &refused(Limit::Allowance, hour));
        credential.answer(started, reading(0.5));
        assert!(credential.check("s", "m").is_err());
        credential.land(Instant::now(), reading(0.9));
        credential.land(started, reading(0.5));
        credential.answer(started, reading(0.5));
        assert_eq!(credential.reading(), reading(0.9));
    }

    #[test]
    fn a_rung_is_climbed_once_per_credential() {
        let credential = credential();
        let ladder = [50, 75, 90, 95];
        for (used, climbed) in [(0.2, false), (0.8, true), (0.8, false), (0.95, true)] {
            credential.land(Instant::now(), reading(used));
            let expected = if climbed { reading(used) } else { vec![] };
            assert_eq!(credential.climb(&ladder), expected);
        }
    }

    #[test]
    fn a_credential_is_read_once_per_interval_and_a_failure_changes_nothing() {
        let meter = Meter::OpenRouterBudget;
        let asked_on = credential();
        asked_on.meter(meter, |_| Ok(reading(0.5)));
        let within = Duration::from_secs(5);
        let landed = || (asked_on.reading() == reading(0.5)).then_some(());
        eventually(within, landed).expect("the reading lands");
        let (ask, asked) = mpsc::channel();
        let read = move |_: &Credential| {
            ask.send(()).unwrap();
            Err("network is down".into())
        };
        asked_on.meter(meter, read.clone());
        assert!(matches!(asked.try_recv(), Err(TryRecvError::Empty)));

        let other = credential();
        other.land(Instant::now(), reading(0.5));
        other.meter(meter, read);
        asked.recv_timeout(within).expect("a read is due");
        let returned = || (Arc::strong_count(&other) == 1).then_some(());
        eventually(within, returned).expect("the read returns");
        assert_eq!(other.reading(), reading(0.5));
    }

    /// Each attempt is held by, and its refusal held against, the key it is
    /// sent under.
    #[test]
    fn a_hold_stays_with_the_key_it_was_said_to() {
        const HOUR: &str = r#"{"error":{"retry_after":3600,"message":"no"}}"#;
        const NOW: &str = r#"{"error":{"retry_after":0,"message":"no"}}"#;
        let engine = Pool::direct_for_test();
        let mut peer = EXECUTOR.block_on(Peer::start());
        let mut account = Account::declared("local");
        account.service.endpoint = format!("{}/v1/", peer.url);
        let provider = engine.keyed_for_test(&account, "sk-first", "m");
        let ask = |on_retry: &dyn Fn()| greet(&provider, on_retry);
        let heard = |peer: &mut Peer, key: &str| {
            let head = EXECUTOR.block_on(peer.request()).head;
            assert!(
                head.contains(&format!("authorization: bearer {key}\r")),
                "{head}"
            );
            assert_eq!(peer.waiting(), 0);
        };
        let held = |failed: ProviderError| {
            assert!(
                matches!(&failed, ProviderError::Refused(why) if why.cause.message.ends_with("earlier limit")),
                "{failed:?}"
            );
        };

        peer.reply(429, HOUR);
        ask(&|| {});
        heard(&mut peer, "sk-first");
        held(ask(&|| {}));

        account.save("sk-second".into());
        peer.reply(400, NOW);
        ask(&|| {});
        heard(&mut peer, "sk-second");

        // The answer comes after the key has changed.
        std::thread::scope(|threads| {
            let late = threads.spawn(|| ask(&|| {}));
            heard(&mut peer, "sk-second");
            account.save("sk-third".into());
            peer.reply(429, HOUR);
            late.join().unwrap();
        });
        peer.reply(400, NOW);
        ask(&|| {});
        heard(&mut peer, "sk-third");

        // A key saved during a wait is the one the retry's refusal holds.
        peer.reply(429, NOW);
        peer.reply(429, HOUR);
        ask(&|| account.save("sk-fourth".into()));
        EXECUTOR.block_on(peer.request());
        heard(&mut peer, "sk-fourth");
        held(ask(&|| {}));

        // Another agent's refusal holds the account while this one waits.
        account.save("sk-fifth".into());
        peer.reply(429, NOW);
        held(ask(&|| {
            let hour = jiff::Timestamp::now() + Duration::from_hours(1);
            let credential = account.credential().unwrap();
            credential.settle("m", &refused(Limit::Allowance, hour));
        }));
        heard(&mut peer, "sk-fifth");
    }
}
