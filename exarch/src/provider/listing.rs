//! Non-blocking model-list fetching for every front-end that opens a picker
//! over a [`ModelCatalog`] — exarch's `/model` overlay and synod's window.
//!
//! No UI thread can spend a network round trip on an account's list, so both
//! seed from cache and fetch the misses in the background — [`FetchState`]
//! names the outcomes, [`Fetches`] pumps the threads, [`Listing`] joins them.

use super::identity::{Account, AccountId};
use super::models::{Listed, ModelCatalog, ModelSource, ProviderEndpoint, names};
use super::unrecorded;
use std::collections::BTreeMap;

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

/// Every available account's model list over a [`ModelCatalog`]: fetch state
/// seeded from the catalog's caches, completed by a [`Fetches`] pump.
pub struct Listing {
    states: BTreeMap<AccountId, ModelsState>,
    fetches: Fetches<AccountId, Vec<Listed>>,
}

impl Listing {
    /// Open a listing over `accounts`: a hit on `catalog`'s memo or fresh disk
    /// entry seeds `Loaded` untouched by the network, a miss seeds `Loading` and
    /// spawns a fetch through its [`ModelSource`] for [`Self::pump`] to drain.
    pub fn open<S>(accounts: &[Account], catalog: &mut ModelCatalog<S>) -> Self
    where
        S: ModelSource + Clone + Send + 'static,
    {
        let mut states = BTreeMap::new();
        let fetches = Fetches::new();
        for account in accounts {
            if let Some(models) = catalog.cached(&account.id) {
                states.insert(account.id.clone(), ModelsState::Loaded(models));
            } else {
                states.insert(account.id.clone(), ModelsState::Loading);
                let (source, account) = (catalog.source().clone(), account.clone());
                fetches.spawn(account.id.clone(), move || {
                    source.list(&account, &unrecorded())
                });
            }
        }
        Self { states, fetches }
    }

    /// Fold every landed fetch into this listing, each success into `catalog`
    /// too, and return the accounts whose state changed. Folding on the
    /// caller's thread is what keeps the catalog's disk write serial.
    pub fn pump<S: ModelSource>(&mut self, catalog: &mut ModelCatalog<S>) -> Vec<AccountId> {
        let mut changed = Vec::new();
        for (account, result) in self.fetches.landed() {
            let state = match result {
                Ok(listed) => {
                    let models = names(&listed);
                    catalog.record(&account, listed);
                    ModelsState::Loaded(models)
                }
                Err(reason) => ModelsState::Failed(reason),
            };
            self.states.insert(account.clone(), state);
            changed.push(account);
        }
        changed
    }

    /// Block until every fetch [`Self::open`] spawned has reported back.
    /// Catalog-free by design: a caller holding the catalog behind a lock
    /// (synod's `refresh_menu`) folds the successes in afterward through
    /// [`ModelCatalog::record`], never holding it across the network.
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

    pub fn is_loading(&self) -> bool {
        self.states
            .values()
            .any(|s| matches!(s, ModelsState::Loading))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Admission;

    /// Lists what only `anthropic` may be asked for.
    #[derive(Clone)]
    struct Anthropic;

    impl ModelSource for Anthropic {
        fn list(&self, account: &Account, _: &Admission) -> Result<Vec<Listed>, String> {
            if account == &Account::built_in("anthropic") {
                Ok(vec![Listed::bare("fetched")])
            } else {
                Err("no resolved credential".into())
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
    fn a_listing_seeds_from_the_catalogue_and_fetches_only_the_misses() {
        let accounts = ["deepseek", "anthropic", "openai"].map(Account::built_in);
        let [cached, missed, refused] = accounts.each_ref().map(|account| account.id.clone());
        let mut catalog = ModelCatalog::memo_only(Anthropic);
        catalog.record(&cached, vec![Listed::bare("cached")]);
        let mut listing = Listing::open(&accounts, &mut catalog);
        let loaded = |listing: &Listing, id, model: &str| matches!(listing.state(id), Some(ModelsState::Loaded(models)) if models == &[model]);
        assert!(loaded(&listing, &cached, "cached"));
        assert!(matches!(listing.state(&missed), Some(ModelsState::Loading)));

        let within = std::time::Duration::from_secs(5);
        ral_core::test_helper::eventually(within, || {
            listing.pump(&mut catalog);
            (!listing.is_loading()).then_some(())
        })
        .expect("every fetch lands");
        assert!(loaded(&listing, &missed, "fetched"));
        assert_eq!(catalog.cached(&missed), Some(vec!["fetched".into()]));
        assert!(matches!(
            listing.state(&refused),
            Some(ModelsState::Failed(_))
        ));
        assert_eq!(catalog.cached(&refused), None);

        let mut catalog = ModelCatalog::memo_only(Anthropic);
        let settled = Listing::open(&accounts, &mut catalog).settle();
        assert_eq!(settled.len(), 3);
        assert!(settled.contains(&(missed, Ok(vec![Listed::bare("fetched")]))));
        assert!(settled.contains(&(refused, Err("no resolved credential".into()))));
    }

    #[test]
    fn settle_drops_a_panicked_fetch_rather_than_hanging() {
        let fetches: Fetches<&str, i32> = Fetches::new();
        fetches.spawn("ok", || Ok(1));
        fetches.spawn("boom", || panic!("a fetch that never sends"));
        assert_eq!(fetches.settle(), [("ok", Ok(1))]);
    }
}
