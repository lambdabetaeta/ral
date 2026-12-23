use crate::wire::{ModelChoice, ModelMenu, Models, ProviderChoice};
use exarch::provider::{
    self,
    credential::CredentialStore,
    identity::{self, Account, AccountId},
    listing::Listing,
    models::{ModelCatalog, ModelSource},
    pricing,
};
use ral_core::sync::LockExt;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Uses cached models only; a miss stays Loading until refresh.
pub(crate) fn menu<S>(store: &Mutex<CredentialStore>, catalog: &Mutex<ModelCatalog<S>>) -> ModelMenu
where
    S: ModelSource,
{
    let available = store.lock_ignore_poison().available();
    menu_from(
        &available,
        &mut catalog.lock_ignore_poison(),
        &BTreeMap::new(),
    )
}

/// Never hold store or catalog locks during network waits.
pub(crate) fn refresh_menu<S>(
    store: &Mutex<CredentialStore>,
    catalog: &Mutex<ModelCatalog<S>>,
) -> ModelMenu
where
    S: ModelSource + Clone + Send + 'static,
{
    let available = store.lock_ignore_poison().available();
    refresh_menu_for(&available, catalog)
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the guard is deliberately held from the fold-in loop through menu_from's read of the same catalog; one lock for both, not one per use"
)]
fn refresh_menu_for<S>(available: &[Account], catalog: &Mutex<ModelCatalog<S>>) -> ModelMenu
where
    S: ModelSource + Clone + Send + 'static,
{
    let listing = {
        let mut catalog = catalog.lock_ignore_poison();
        Listing::open(available, &mut catalog)
    };
    let results = listing.settle();

    // Load pricing off the lock, before computing reasoning flags.
    pricing::ensure_loaded_blocking();

    let mut catalog = catalog.lock_ignore_poison();
    let mut failed = BTreeMap::new();
    for (id, result) in results {
        match result {
            Ok(models) => catalog.record(&id, models),
            Err(reason) => {
                failed.insert(id, reason);
            }
        }
    }
    menu_from(available, &mut catalog, &failed)
}

fn menu_from<S>(
    available: &[Account],
    catalog: &mut ModelCatalog<S>,
    failed: &BTreeMap<AccountId, String>,
) -> ModelMenu
where
    S: ModelSource,
{
    let providers = available
        .iter()
        .map(|account| provider_choice(account, available, catalog, failed))
        .collect();
    ModelMenu {
        providers,
        efforts: provider::EFFORT_LADDER
            .iter()
            .map(|(label, _)| label.to_string())
            .collect(),
        default_effort: provider::default_effort_label().to_string(),
    }
}

fn offers(listed: Vec<String>, caps: impl Fn(&str) -> pricing::ModelCaps) -> Vec<ModelChoice> {
    listed
        .into_iter()
        .map(|name| {
            let reasoning = caps(&name).supports(pricing::Param::Reasoning);
            ModelChoice { name, reasoning }
        })
        .collect()
}

fn provider_choice<S>(
    account: &Account,
    available: &[Account],
    catalog: &mut ModelCatalog<S>,
    failed: &BTreeMap<AccountId, String>,
) -> ProviderChoice
where
    S: ModelSource,
{
    let models = match catalog.cached(&account.id) {
        Some(listed) => Models::Listed {
            choices: offers(listed, pricing::caps_or_default),
        },
        None => failed
            .get(&account.id)
            .map_or(Models::Loading, |reason| Models::Failed {
                reason: reason.clone(),
            }),
    };
    ProviderChoice {
        account: account.id.as_str().to_string(),
        label: identity::label(account, available),
        models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exarch::provider::Admission;
    use exarch::provider::models::{Listed, ProviderEndpoint};

    /// Lists a model for `anthropic` alone.
    #[derive(Clone)]
    struct Anthropic;

    impl ModelSource for Anthropic {
        fn list(&self, account: &Account, _: &Admission) -> Result<Vec<Listed>, String> {
            if account.id.as_str() == "anthropic" {
                Ok(vec![Listed::bare("model-a")])
            } else {
                Err("network down".into())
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

    fn accounts() -> [Account; 2] {
        let named = |name| identity::ServiceName::declared(name).unwrap();
        ["anthropic", "deepseek"]
            .map(|name| Account::of_service(identity::built_in(&named(name)).unwrap()))
    }

    #[test]
    fn reasoning_is_tagged_per_model_from_the_injected_caps() {
        let out = offers(vec!["reasoner".to_string(), "chat".to_string()], |m| {
            pricing::ModelCaps {
                supported_parameters: if m == "reasoner" {
                    vec!["reasoning".to_string()]
                } else {
                    vec!["temperature".to_string()]
                },
                ..Default::default()
            }
        });
        assert!(out[0].reasoning);
        assert!(!out[1].reasoning);
    }

    #[test]
    fn a_menu_loads_until_a_refresh_lists_or_says_why_not() {
        let mut catalog = ModelCatalog::memo_only(Anthropic);
        let menu = menu_from(&accounts(), &mut catalog, &BTreeMap::new());
        let loading = |choice: &ProviderChoice| matches!(choice.models, Models::Loading);
        assert_eq!(menu.providers.len(), 2);
        assert!(menu.providers.iter().all(loading));

        let catalog = Mutex::new(catalog);
        let menu = refresh_menu_for(&accounts(), &catalog);
        let [listed, failed] = &menu.providers[..] else {
            panic!("a choice for each account")
        };
        assert!(matches!(
            &listed.models,
            Models::Listed { choices } if choices.len() == 1 && choices[0].name == "model-a"
        ));
        assert!(matches!(
            &failed.models,
            Models::Failed { reason } if reason == "network down"
        ));
        let mut catalog = catalog.lock_ignore_poison();
        let cached = accounts().map(|account| catalog.cached(&account.id));
        assert_eq!(cached, [Some(vec!["model-a".to_owned()]), None]);
    }
}
