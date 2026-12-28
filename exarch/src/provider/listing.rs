//! Non-blocking model-list fetching for every front-end that opens a picker
//! over a [`ModelCatalog`] — exarch's `/model` overlay and synod's window.
//!
//! No UI thread can spend a network round trip on an account's list, so both
//! show the kept one and fetch afresh in the background — [`FetchState`]
//! names the outcomes and [`Fetches`] pumps the threads.

use super::identity::{Account, AccountId};
use super::models::{ListedModel, ModelCatalog, ModelSource, ProviderEndpoint};
use super::unrecorded;
use std::sync::Arc;

/// One background fetch's state, over an account's model list
/// ([`ModelsState`]) or a model's serving providers ([`EndpointsState`]).
#[derive(Clone)]
pub enum FetchState<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

impl<T> From<Result<T, String>> for FetchState<T> {
    fn from(fetched: Result<T, String>) -> Self {
        fetched.map_or_else(Self::Failed, Self::Loaded)
    }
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

/// Ask each of `accounts` anew for its models.
pub fn fetch_lists<S>(
    accounts: &[Account],
    catalog: &Arc<ModelCatalog<S>>,
) -> Fetches<AccountId, Vec<ListedModel>>
where
    S: ModelSource + Send + Sync + 'static,
{
    let fetches = Fetches::new();
    for account in accounts {
        let (catalog, account) = (Arc::clone(catalog), account.clone());
        fetches.spawn(account.id.clone(), move || {
            catalog.fetch(&account, &unrecorded())
        });
    }
    fetches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_drops_a_panicked_fetch_rather_than_hanging() {
        let fetches: Fetches<&str, i32> = Fetches::new();
        fetches.spawn("ok", || Ok(1));
        fetches.spawn("boom", || panic!("a fetch that never sends"));
        assert_eq!(fetches.settle(), [("ok", Ok(1))]);
    }
}
