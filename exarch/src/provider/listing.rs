//! Non-blocking model-list fetching for every front-end that opens a picker
//! over a [`ModelCatalog`] — exarch's `/model` overlay and synod's window.
//!
//! No UI thread can spend a network round trip on an account's list, so both
//! show the kept one and fetch afresh in the background — [`FetchState`]
//! names the outcomes, [`Fetches`] pumps the threads, [`Listing`] joins them.

use super::identity::{Account, AccountId};
use super::models::{Listed, ModelCatalog, ModelSource, ProviderEndpoint, names};
use super::unrecorded;
use std::collections::BTreeMap;
use std::sync::Arc;

/// One background fetch's state, over an account's model list
/// ([`ModelsState`]) or a model's serving providers ([`EndpointsState`]).
#[derive(Clone)]
pub enum FetchState<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

/// One account's model-list fetch state.
pub type ModelsState = FetchState<Vec<String>>;

/// One model's serving-provider (`OpenRouter` `/endpoints`) fetch state, keyed
/// by model id; `Failed` leaves the via on `auto`, `OpenRouter`'s own choice.
pub type EndpointsState = FetchState<Vec<ProviderEndpoint>>;

/// A keyed background-fetch pump: one thread per key, all reporting through one
/// channel, so [`Self::landed`] never blocks and results fold in arrival order.
pub struct Fetches<K, T> {
    tx: std::sync::mpsc::Sender<(K, Result<T, String>)>,
    rx: std::sync::mpsc::Receiver<(K, Result<T, String>)>,
}

impl<K, T> Default for Fetches<K, T> {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { tx, rx }
    }
}

impl<K, T> Fetches<K, T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `fetch` on its own thread and send `(key, fetch())` back. The send
    /// fails only when the pump is already dropped — nothing left to hand it to.
    pub fn spawn(&self, key: K, fetch: impl FnOnce() -> Result<T, String> + Send + 'static)
    where
        K: Send + 'static,
        T: Send + 'static,
    {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = fetch();
            let _ = tx.send((key, result));
        });
    }

    /// Every fetch that has landed since the last call, without blocking.
    pub fn landed(&mut self) -> Vec<(K, Result<T, String>)> {
        std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
    }

    /// Block until every outstanding fetch has reported back, in arrival order.
    /// Dropping this pump's own sender first is what ends the loop: `recv`
    /// reports the channel closed once every clone has gone, including a
    /// panicking thread's, which unwound past its send. Hence no fetch count
    /// and no timeout — the transport's per-read idle timeout makes a wedged
    /// fetch error and send of its own accord.
    pub fn settle(self) -> Vec<(K, Result<T, String>)> {
        drop(self.tx);
        std::iter::from_fn(|| self.rx.recv().ok()).collect()
    }
}

/// Every available account's model list over a [`ModelCatalog`]: what is
/// already known, replaced as a [`Fetches`] pump lands.
pub struct Listing {
    states: BTreeMap<AccountId, ModelsState>,
    fetches: Fetches<AccountId, Vec<Listed>>,
}

impl Listing {
    /// Open a listing over `accounts`, asking each anew on its own thread. Until
    /// it answers, one already listed is `Loaded`, any other `Loading`.
    pub fn open<S>(accounts: &[Account], catalog: &Arc<ModelCatalog<S>>) -> Self
    where
        S: ModelSource + Send + Sync + 'static,
    {
        let mut states = BTreeMap::new();
        let fetches = Fetches::new();
        for account in accounts {
            let state = account.listing().map_or(ModelsState::Loading, |listed| {
                ModelsState::Loaded(names(&listed))
            });
            states.insert(account.id.clone(), state);
            let (catalog, account) = (Arc::clone(catalog), account.clone());
            fetches.spawn(account.id.clone(), move || {
                catalog.fetch(&account, &unrecorded())
            });
        }
        Self { states, fetches }
    }

    /// Fold every landed fetch into this listing and return the accounts heard
    /// from. A failure never replaces a list.
    pub fn pump(&mut self) -> Vec<AccountId> {
        let mut changed = Vec::new();
        for (account, result) in self.fetches.landed() {
            let state = match result {
                Ok(listed) => ModelsState::Loaded(names(&listed)),
                Err(reason) => match self.states.remove(&account) {
                    Some(kept @ ModelsState::Loaded(_)) => kept,
                    _ => ModelsState::Failed(reason),
                },
            };
            self.states.insert(account.clone(), state);
            changed.push(account);
        }
        changed
    }

    /// Block until every fetch [`Self::open`] spawned has reported back.
    pub fn settle(self) -> Vec<(AccountId, Result<Vec<Listed>, String>)> {
        self.fetches.settle()
    }

    /// `account`'s current fetch state, if this listing opened it.
    pub fn state(&self, account: &AccountId) -> Option<&ModelsState> {
        self.states.get(account)
    }

    pub fn states(&self) -> impl Iterator<Item = (&AccountId, &ModelsState)> {
        self.states.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Admission;
    use crate::provider::credential::Credential;
    use crate::provider::models::ListingNeed;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Lists `kept` to all until moved on; then `fetched`, to `deepseek` and
    /// `anthropic` alone.
    struct MovingOn(Arc<AtomicBool>);

    impl ModelSource for MovingOn {
        fn list(
            &self,
            account: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<Listed>, String> {
            if !self.0.load(Ordering::Relaxed) {
                return Ok(vec![Listed::bare("kept")]);
            }
            match account.id.as_str() {
                "deepseek" | "anthropic" => Ok(vec![Listed::bare("fetched")]),
                _ => Err("network down".into()),
            }
        }

        fn endpoints(
            &self,
            _: &Account,
            _: &str,
            _: &Admission,
        ) -> Result<Vec<ProviderEndpoint>, String> {
            unreachable!("only listings are asked for")
        }
    }

    #[test]
    fn a_listing_shows_what_is_kept_and_asks_every_account_anew() {
        let keyed = || {
            ["deepseek", "anthropic", "openai", "openrouter"].map(|name| {
                let account = Account::built_in(name);
                account.save("sk-test".into());
                account
            })
        };
        let accounts = keyed();
        let [replaced, missed, unreached, refused] =
            accounts.each_ref().map(|account| account.id.clone());
        let moved_on = Arc::new(AtomicBool::new(false));
        let catalog = Arc::new(ModelCatalog::memo_only(MovingOn(Arc::clone(&moved_on))));
        for account in [&accounts[0], &accounts[2]] {
            catalog
                .listing(account, ListingNeed::AnyFresh, &unrecorded())
                .unwrap();
        }
        moved_on.store(true, Ordering::Relaxed);
        let mut listing = Listing::open(&accounts, &catalog);
        let loaded = |listing: &Listing, id, model: &str| matches!(listing.state(id), Some(ModelsState::Loaded(models)) if models == &[model]);
        assert!(loaded(&listing, &replaced, "kept"));
        assert!(loaded(&listing, &unreached, "kept"));
        assert!(matches!(listing.state(&missed), Some(ModelsState::Loading)));

        let within = std::time::Duration::from_secs(5);
        let mut changed = Vec::new();
        ral_core::test_helper::eventually(within, || {
            changed.extend(listing.pump());
            (changed.len() == 4).then_some(())
        })
        .expect("every fetch lands");
        assert!(loaded(&listing, &replaced, "fetched"));
        assert!(loaded(&listing, &missed, "fetched"));
        assert!(loaded(&listing, &unreached, "kept"));
        assert_eq!(accounts[2].listing(), Some(vec![Listed::bare("kept")]));
        assert!(matches!(
            listing.state(&refused),
            Some(ModelsState::Failed(_))
        ));

        let settled = Listing::open(&keyed(), &catalog).settle();
        assert_eq!(settled.len(), 4);
        assert!(settled.contains(&(missed, Ok(vec![Listed::bare("fetched")]))));
        assert!(settled.contains(&(refused, Err("network down".into()))));
    }

    #[test]
    fn settle_drops_a_panicked_fetch_rather_than_hanging() {
        let fetches: Fetches<&str, i32> = Fetches::new();
        fetches.spawn("ok", || Ok(1));
        fetches.spawn("boom", || panic!("a fetch that never sends"));
        assert_eq!(fetches.settle(), [("ok", Ok(1))]);
    }
}
