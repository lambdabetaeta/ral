//! One owner for provider construction.
//!
//! [`ProviderSource`] builds live providers from an application's [`ProviderStores`].
//! A scripted source builds them from scripts, without the network. No other code builds one.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::scripted::Script;

use ral_core::sync::LockExt;

use super::allowance::{self, Readings};
use super::credential::CredentialStore;
use super::identity::{self, Auth, built_in_services, scripted_service};
use super::models::{ListedModel, ListingNeed, LiveSource, ModelCatalog, ProviderEndpoint};
use super::pricing::ModelCaps;
use super::{
    Account, Admission, Backend, ModelSelection, Pool, Provider, ReasoningEffort, Tuning,
    UpstreamList, accounts, pricing, unrecorded,
};
use crate::app::App;

/// The engine, credentials and model catalog an application shares.
///
/// Exarch builds one provider source. Synod shares the stores across its
/// conversations and builds a provider source for each.
///
/// Lock discipline: the store is locked briefly, never across a network call, a
/// vault call, a picker frame, or a machine boot. Under its lock only an
/// account's access and then its sign-in's state are taken; under the catalog's
/// cache lock, an account's access alone. A credential's account reading is a leaf,
/// locked for one call and never with either. A UI thread must never hold the
/// store while waiting on an agent thread, which takes it whenever it builds a
/// provider.
#[derive(Clone)]
pub struct ProviderStores {
    pub engine: Arc<Pool>,
    pub store: Arc<Mutex<CredentialStore>>,
    pub catalog: Arc<ModelCatalog<LiveSource>>,
}

impl ProviderStores {
    /// Stores over `store`, with a catalog cached under `app`'s directories.
    pub fn new(store: CredentialStore, app: App) -> Self {
        let engine = Pool::new(app);
        let source = LiveSource(Arc::clone(&engine));
        let catalog = ModelCatalog::new(source, app, &store.available());
        Self {
            engine,
            store: Arc::new(Mutex::new(store)),
            catalog: Arc::new(catalog),
        }
    }

    /// Stores over `store` that keep nothing on disk and fetch no prices.
    #[cfg(test)]
    pub(crate) fn offline_for_test(store: CredentialStore) -> Self {
        pricing::never_ask();
        let engine = Arc::new(Pool::with_client(crate::provider::fixture::client()));
        let catalog = ModelCatalog::memo_only(LiveSource(Arc::clone(&engine)));
        Self {
            engine,
            store: Arc::new(Mutex::new(store)),
            catalog: Arc::new(catalog),
        }
    }
}

/// An account, one of its models, and the upstreams it is served via: what a
/// mint is asked for. `via` is `None` to leave the upstream to a routing
/// service, and must be for any other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub account: Account,
    pub model: String,
    pub via: Option<UpstreamList>,
}

/// A model and its tuning: what a human picks and an agent runs on.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub choice: Choice,
    pub tuning: Tuning,
}

/// The part of a [`Pick`] sent to the run, which finds the account.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickByName {
    /// Its id.
    pub account: String,
    pub model: String,
    pub via: Option<UpstreamList>,
    pub tuning: Tuning,
}

impl PickByName {
    pub fn of(pick: &Pick) -> Self {
        let Choice {
            account,
            model,
            via,
        } = &pick.choice;
        Self {
            account: account.id.as_str().into(),
            model: model.clone(),
            via: via.clone(),
            tuning: pick.tuning.clone(),
        }
    }
}

/// Where a session's providers come from.
pub enum ProviderSource {
    /// Live providers backed by the application's stores.
    Live(ProviderStores),
    /// A scripted session: each mint takes the next script, and none is left
    /// unless given.
    Scripted(Mutex<VecDeque<Script>>),
}

/// `model`'s context window, refusing it unless `listed`, the serving
/// account's listing, names it: the listing's own figure, else the `catalog`'s.
fn window_of(
    listed: &[ListedModel],
    model: &str,
    label: &str,
    catalog: Option<u64>,
) -> Result<Option<u64>, String> {
    let entry = listed
        .iter()
        .find(|m| m.id == model)
        .ok_or_else(|| format!("'{label}' does not list model '{model}'"))?;
    Ok(entry.context_window.or(catalog))
}

/// The next script of a scripted session, to mint `model` with.
fn next_script(scripts: &Mutex<VecDeque<Script>>, model: &str) -> Result<Script, String> {
    scripts
        .lock_ignore_poison()
        .pop_front()
        .ok_or_else(|| format!("this scripted session has no script left to mint {model}"))
}

/// The account `saved` was recorded on: refused unless the store still knows
/// it, on the same service, with a credential.
fn recorded_account(store: &CredentialStore, saved: &ModelSelection) -> Result<Account, String> {
    let ModelSelection {
        model,
        service,
        account: id,
        ..
    } = saved;
    let account = accounts::find(store, id).map_err(|why| {
        format!(
            "{why}, and the recorded model '{model}' ({service}) runs on it: sign in to it, \
             set its API key or declare its endpoint again, then resume"
        )
    })?;
    let now = account.service.name.as_str();
    if now != service {
        return Err(format!(
            "account '{id}' is on service '{now}', but the recorded model '{model}' ran on \
             '{service}': restore the '{service}' account under that name, then resume"
        ));
    }
    if !account.is_available() {
        let label = identity::label(&account, &store.available());
        let remedy = match &account.service.auth {
            Auth::Key(var) => format!("set {var} or save its key"),
            Auth::OAuth(_) => "sign in to it again".into(),
        };
        return Err(format!(
            "{label} has no resolved credential: {remedy}, then resume"
        ));
    }
    Ok(account)
}

/// The window `model` runs under via `via` on `account`: refused unless its
/// service routes and the model's endpoints, fetched by `endpoints` if they can
/// be, list every upstream `via` names; else the least its upstreams hold.
fn window_via(
    account: &Account,
    label: &str,
    model: &str,
    via: &UpstreamList,
    listed: Option<u64>,
    endpoints: impl FnOnce() -> Result<Vec<ProviderEndpoint>, String>,
) -> Result<Option<u64>, String> {
    if !account.service.routes {
        return Err(format!(
            "'{label}' does not route, so it cannot serve '{model}' via {via}"
        ));
    }
    // Offline: no request goes past `via`, so a wrong one is refused by the service.
    let Ok(endpoints) = endpoints() else {
        return Ok(listed);
    };
    via.window(&endpoints, listed)
        .map_err(|why| format!("'{model}' via {via}: {why}"))
}

/// The selection `choice` can carry: `tuning` as `caps` admits it, the least
/// effort for none where the model always thinks, and on a plan, which refuses
/// sampling and an output cap, its effort alone.
fn selection(
    choice: &Choice,
    label: String,
    context_window: Option<u64>,
    caps: &ModelCaps,
    tuning: &Tuning,
    max_tokens: Option<u32>,
) -> ModelSelection {
    let Choice {
        account,
        model,
        via,
    } = choice;
    let mut tuning = tuning.clone().masked(caps);
    if matches!(tuning.effort, Some(ReasoningEffort::Zero)) && identity::always_thinks(model) {
        tuning.effort = Some(ReasoningEffort::Low);
    }
    let (tuning, max_tokens) = if account.service.shares_a_plan() {
        (
            Tuning {
                effort: tuning.effort,
                ..Tuning::default()
            },
            None,
        )
    } else {
        (tuning, max_tokens)
    };
    ModelSelection {
        model: model.clone(),
        context_window,
        sees: caps.sees(),
        label,
        service: account.service.name.as_str().to_string(),
        account: account.id.as_str().to_string(),
        via: via.clone(),
        tuning,
        max_tokens,
    }
}

impl ProviderSource {
    /// Serve `scripts` in order.
    pub fn scripted(scripts: impl IntoIterator<Item = Script>) -> Self {
        Self::Scripted(Mutex::new(scripts.into_iter().collect()))
    }

    /// Every account this session can authenticate as.
    pub fn available(&self) -> Vec<Account> {
        match self {
            Self::Live(stores) => stores.store.lock_ignore_poison().available(),
            Self::Scripted(_) => Vec::new(),
        }
    }

    /// The pick `named` names on this session's accounts. A scripted session has
    /// those of the scripted and the built-in services.
    ///
    /// # Errors
    /// No such account is known.
    pub(crate) fn pick(&self, named: PickByName) -> Result<Pick, String> {
        let PickByName {
            account: id,
            model,
            via,
            tuning,
        } = named;
        let account = match self {
            Self::Live(stores) => accounts::find(&stores.store.lock_ignore_poison(), &id)?,
            Self::Scripted(_) => std::iter::once(scripted_service())
                .chain(built_in_services())
                .map(Account::of_service)
                .find(|account| account.id.as_str() == id)
                .ok_or_else(|| format!("no account '{id}' is known on this computer"))?,
        };
        let choice = Choice {
            account,
            model,
            via,
        };
        Ok(Pick { choice, tuning })
    }

    /// Mint `choice` on this session's engine — the one place every
    /// selection is built (bar [`Provider::scripted`]): its account must list
    /// its model, and serve it via its upstreams.
    ///
    /// # Errors
    /// If a scripted source has no script left, if the account has no
    /// resolved credential, if its listing cannot be had or does not name the
    /// model, or if the via is refused: on a service that does not route, or
    /// naming an upstream the model's endpoints do not list.
    pub fn build(
        &self,
        choice: &Choice,
        tuning: &Tuning,
        max_tokens: Option<u32>,
        admit: &Admission,
    ) -> Result<Arc<Provider>, String> {
        let Choice {
            account,
            model,
            via,
        } = choice;
        let stores = match self {
            Self::Live(stores) => stores,
            Self::Scripted(scripts) => {
                let script = next_script(scripts, model)?;
                let label = identity::label(account, &[]);
                let caps = ModelCaps::default();
                return Ok(Arc::new(Provider {
                    backend: Backend::Scripted(script),
                    account: account.clone(),
                    selected: selection(choice, label, None, &caps, tuning, max_tokens),
                }));
            }
        };
        let available = stores.store.lock_ignore_poison().available();
        let label = identity::label(account, &available);
        if !account.is_available() {
            return Err(format!("{label} has no resolved credential"));
        }
        let listing = stores
            .catalog
            .listing(account, ListingNeed::Containing(model), admit)
            .map_err(|why| format!("{label} could not list its models: {why}"))?;
        // For the window and the mask.
        stores.engine.await_pricing();
        let catalog = pricing::caps_or_default(model).context_window;
        let listed = window_of(&listing, model, &label, catalog)?;
        let context_window = match via {
            None => listed,
            Some(via) => window_via(account, &label, model, via, listed, || {
                stores.catalog.endpoints(account, model, admit)
            })?,
        };
        // Read again, for the catalog may have come meanwhile.
        let caps = pricing::caps_or_default(model);
        let selected = selection(choice, label, context_window, &caps, tuning, max_tokens);
        Ok(Arc::new(Provider {
            backend: Backend::Live(Arc::clone(&stores.engine)),
            account: account.clone(),
            selected,
        }))
    }

    /// Rebuild the provider `saved` records, exactly as recorded: no listing
    /// is read and no request made, so it works offline.
    ///
    /// # Errors
    /// If a scripted source has no script left, or if the recorded account is
    /// unknown, is on another service, or has no resolved credential.
    pub(crate) fn reopen(&self, saved: &ModelSelection) -> Result<Arc<Provider>, String> {
        let account = self.account_for(saved)?;
        let backend = match self {
            Self::Live(stores) => Backend::Live(Arc::clone(&stores.engine)),
            Self::Scripted(scripts) => Backend::Scripted(next_script(scripts, &saved.model)?),
        };
        Ok(Arc::new(Provider {
            backend,
            account,
            selected: saved.clone(),
        }))
    }

    /// The account that [`Self::reopen`] would rebuild `saved` on, building nothing.
    ///
    /// # Errors
    /// If the recorded account is unknown, is on another service, or has no resolved credential.
    pub(crate) fn account_for(&self, saved: &ModelSelection) -> Result<Account, String> {
        match self {
            Self::Live(stores) => recorded_account(&stores.store.lock_ignore_poison(), saved),
            Self::Scripted(_) => Ok(Account::of_service(scripted_service())),
        }
    }

    /// The shared credentials and catalog; `None` for a scripted source.
    pub fn stores(&self) -> Option<&ProviderStores> {
        match self {
            Self::Live(stores) => Some(stores),
            Self::Scripted(_) => None,
        }
    }

    /// The survey of the available accounts' allowances, to run off the UI thread. `None` for a scripted source.
    pub fn survey_allowances(&self) -> Option<impl FnOnce() -> Readings + Send + use<>> {
        let Self::Live(stores) = self else {
            return None;
        };
        let accounts = stores.store.lock_ignore_poison().available();
        let engine = Arc::clone(&stores.engine);
        Some(move || {
            allowance::survey(&accounts, |account, credential| {
                allowance::read(&engine, account.service.meter, credential, &unrecorded())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Login, effort_label};

    /// A selection no listing or current default would produce.
    fn recorded(account: &Account) -> ModelSelection {
        ModelSelection {
            model: "withdrawn-model".into(),
            context_window: Some(12_345),
            sees: true,
            label: "the label at the choice".into(),
            service: account.service.name.as_str().into(),
            account: account.id.as_str().into(),
            via: Some(UpstreamList::parse("deepinfra/fp8").unwrap()),
            tuning: Tuning {
                effort: Some(ReasoningEffort::Low),
                temperature: Some(0.25),
                top_p: Some(0.5),
            },
            max_tokens: Some(77),
        }
    }

    #[test]
    fn reopening_keeps_the_recorded_selection_and_reads_no_catalogue() {
        let account = Account::built_in("openrouter");
        let mut store = CredentialStore::default();
        store.declare(account.clone());
        account.save("sk-test".into());
        let saved = recorded(&account);
        let provider_source = ProviderSource::Live(ProviderStores::offline_for_test(store));
        let provider = provider_source.reopen(&saved).unwrap();
        assert_eq!(provider.selected(), &saved);
        assert_eq!(provider.account(), &account);
        assert_eq!(account.listing(), None);
        let catalog = &provider_source.stores().unwrap().catalog;
        assert_eq!(catalog.cached_endpoints(&saved.model), None);
    }

    #[test]
    fn a_scripted_source_reopens_on_its_next_script() {
        let saved = recorded(&Account::of_service(scripted_service()));
        let provider_source = ProviderSource::scripted([Script::new()]);
        assert_eq!(provider_source.reopen(&saved).unwrap().selected(), &saved);
        let spent = provider_source.reopen(&saved).err().unwrap();
        assert!(spent.contains("no script left"), "{spent}");
    }

    #[test]
    fn a_reopening_refused_says_what_is_missing_and_its_remedy() {
        let account = Account::built_in("openrouter");
        let mut unkeyed = CredentialStore::default();
        unkeyed.declare(account.clone());
        let mut keyed = CredentialStore::default();
        let configured = Account::built_in("openrouter");
        keyed.declare(configured.clone());
        configured.save("sk-test".into());
        let elsewhere = ModelSelection {
            service: "anthropic".into(),
            ..recorded(&account)
        };
        for (store, saved, parts) in [
            (
                CredentialStore::default(),
                recorded(&account),
                &["'openrouter'", "withdrawn-model", "sign in", "resume"][..],
            ),
            (unkeyed, recorded(&account), &["OPENROUTER_API_KEY"]),
            (
                keyed,
                elsewhere,
                &["'openrouter'", "'anthropic'", "restore", "resume"],
            ),
        ] {
            let why = ProviderSource::Live(ProviderStores::offline_for_test(store))
                .reopen(&saved)
                .err()
                .unwrap();
            assert!(parts.iter().all(|part| why.contains(part)), "{why}");
        }
    }

    #[test]
    fn a_via_on_a_service_that_does_not_route_is_refused() {
        let via = UpstreamList::parse("deepinfra").unwrap();
        let anthropic = Account::built_in("anthropic");
        let refused = window_via(&anthropic, "anthropic", "m", &via, None, || {
            panic!("a service that does not route lists no upstreams")
        });
        assert_eq!(
            refused.unwrap_err(),
            "'anthropic' does not route, so it cannot serve 'm' via deepinfra"
        );
    }

    #[test]
    fn a_selection_carries_only_what_its_plan_and_its_model_take() {
        let tuning = Tuning {
            effort: Some(ReasoningEffort::Medium),
            temperature: Some(0.5),
            top_p: Some(0.9),
        };
        let pick_under = |account: Account, caps: &ModelCaps| {
            let choice = Choice {
                account,
                model: "m".into(),
                via: None,
            };
            selection(&choice, String::new(), None, caps, &tuning, Some(10))
        };
        let pick = |account| pick_under(account, &ModelCaps::default());
        let plan = pick(Account::login(Login::Chatgpt, "a", "a@x"));
        let effort_alone = Tuning {
            effort: tuning.effort.clone(),
            ..Tuning::default()
        };
        assert_eq!((plan.tuning, plan.max_tokens), (effort_alone, None));
        for account in [
            Account::built_in("openai"),
            Account::login(Login::Codex, "a", "a@x"),
        ] {
            let picked = pick(account);
            assert_eq!(
                (picked.tuning, picked.max_tokens),
                (tuning.clone(), Some(10))
            );
        }
        let unreasoning = ModelCaps {
            supported_parameters: vec!["temperature".into(), "top_p".into()],
            ..ModelCaps::default()
        };
        let picked = pick_under(Account::built_in("openai"), &unreasoning);
        let sampling_alone = Tuning {
            effort: None,
            ..tuning.clone()
        };
        assert_eq!(picked.tuning, sampling_alone);

        let unthinking = Tuning {
            effort: Some(ReasoningEffort::Zero),
            ..Tuning::default()
        };
        for (model, effort) in [("claude-opus-5-6", "low"), ("claude-opus-5", "zero")] {
            let choice = Choice {
                account: Account::built_in("anthropic"),
                model: model.into(),
                via: None,
            };
            let caps = ModelCaps::default();
            let picked = selection(&choice, String::new(), None, &caps, &unthinking, None);
            assert_eq!(effort_label(&picked.tuning.effort), Some(effort), "{model}");
        }
    }
}
