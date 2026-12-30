//! The model lists of several accounts, asked for at once: `exarch`'s `/model` and synod's window
//! show the kept ones meanwhile.

use super::identity::{Account, AccountId};
use super::models::{ListedModel, ModelCatalog, ModelSource, ProviderEndpoint};
use super::unrecorded;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, mpsc};
use std::thread;

/// One background fetch's state, over an account's model list
/// ([`ModelsState`]) or a model's serving providers ([`EndpointsState`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

/// Ask each of `accounts` anew for its models, and give the answers as they arrive; an account whose
/// fetch panics has none.
pub fn fetch_lists<S>(
    accounts: &[Account],
    catalog: &Arc<ModelCatalog<S>>,
) -> impl Iterator<Item = (AccountId, Result<Vec<ListedModel>, String>)> + use<S>
where
    S: ModelSource + Send + Sync + 'static,
{
    let (landing, landed) = mpsc::channel();
    for account in accounts {
        let (catalog, account, answer) = (Arc::clone(catalog), account.clone(), landing.clone());
        let id = account.id.clone();
        // A send fails only where nobody waits any more.
        let asked = thread::Builder::new().spawn(move || {
            let fetched = catalog.fetch(&account, &unrecorded());
            let _ = answer.send((account.id, fetched));
        });
        if let Err(why) = asked {
            let _ = landing.send((id, Err(format!("no thread to ask with: {why}"))));
        }
    }
    landed.into_iter()
}
