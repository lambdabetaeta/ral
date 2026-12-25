use crate::wire::{ModelChoice, ModelMenu, Models, ProviderChoice};
use exarch::provider::{
    self,
    credential::CredentialStore,
    identity::{self, Account, AccountId},
    listing::Listing,
    models::{ModelCatalog, ModelSource, names},
    pricing,
};
use ral_core::sync::LockExt;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Uses listings already known; a miss stays Loading until refresh.
pub(crate) fn menu(store: &Mutex<CredentialStore>) -> ModelMenu {
    let available = store.lock_ignore_poison().available();
    menu_from(&available, &BTreeMap::new())
}

/// Never hold the store lock during network waits.
pub(crate) fn refresh_menu<S>(
    store: &Mutex<CredentialStore>,
    catalog: &Arc<ModelCatalog<S>>,
) -> ModelMenu
where
    S: ModelSource + Send + Sync + 'static,
{
    let asked = store.lock_ignore_poison().available();
    let failed = Listing::open(&asked, catalog)
        .settle()
        .into_iter()
        .filter_map(|(id, result)| Some((id, result.err()?)))
        .collect();
    // Read again: an account removed during the wait is not brought back.
    let available = store.lock_ignore_poison().available();
    menu_from(&available, &failed)
}

fn menu_from(available: &[Account], failed: &BTreeMap<AccountId, String>) -> ModelMenu {
    let providers = available
        .iter()
        .map(|account| provider_choice(account, available, failed))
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

fn provider_choice(
    account: &Account,
    available: &[Account],
    failed: &BTreeMap<AccountId, String>,
) -> ProviderChoice {
    let models = match account.listing() {
        Some(listed) => Models::Listed {
            choices: offers(names(&listed), pricing::caps_or_default),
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
    use exarch::provider::credential::Credential;
    use exarch::provider::models::{Listed, ProviderEndpoint};

    /// Lists a model for `anthropic` alone.
    struct Anthropic;

    impl ModelSource for Anthropic {
        fn list(
            &self,
            account: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<Listed>, String> {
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
        let named = |name: &str| identity::ServiceName::declared(name).unwrap();
        let adapter = identity::adapter_for_protocol("completions", "test").unwrap();
        // Declared, so each has a credential from the start.
        ["anthropic", "deepseek"].map(|name| {
            let service = identity::Service::declared(named(name), "http://localhost/", adapter);
            Account::of_service(service.unwrap())
        })
    }

    fn holding(accounts: &[Account]) -> Arc<Mutex<CredentialStore>> {
        let mut store = CredentialStore::default();
        for account in accounts {
            store.declare(account.clone());
        }
        Arc::new(Mutex::new(store))
    }

    /// Removes each account while it is being listed.
    struct Removing(Arc<Mutex<CredentialStore>>);

    impl ModelSource for Removing {
        fn list(
            &self,
            account: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<Listed>, String> {
            self.0.lock_ignore_poison().retire(&account.id);
            Ok(vec![Listed::bare("model-a")])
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
    fn an_account_removed_during_a_refresh_stays_off_the_menu() {
        let store = holding(&accounts());
        let catalog = Arc::new(ModelCatalog::memo_only(Removing(Arc::clone(&store))));
        assert!(refresh_menu(&store, &catalog).providers.is_empty());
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
        let accounts = accounts();
        let menu = menu_from(&accounts, &BTreeMap::new());
        let loading = |choice: &ProviderChoice| matches!(choice.models, Models::Loading);
        assert_eq!(menu.providers.len(), 2);
        assert!(menu.providers.iter().all(loading));

        let catalog = Arc::new(ModelCatalog::memo_only(Anthropic));
        let menu = refresh_menu(&holding(&accounts), &catalog);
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
        let cached = accounts.each_ref().map(Account::listing);
        assert_eq!(cached, [Some(vec![Listed::bare("model-a")]), None]);
    }
}
