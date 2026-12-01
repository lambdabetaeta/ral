//! Environment keys outrank saved keys; endpoint declarations contain no keys.

use crate::product::Product;
use crate::wire::{Account, AccountList, Choice};
use exarch::provider::accounts;
use exarch::provider::credential::CredentialStore;
use exarch::provider::identity::{self, Account as ProviderAccount};
use exarch::provider::keychain::Keychain;
use exarch::provider::models::resolve_account;
use exarch::wallet::Wallet;
use ral_core::sync::LockExt;
use std::sync::Mutex;

pub(crate) fn wallet(product: &'static Product) -> Result<Wallet, String> {
    Wallet::of(product.app, product.config_file, product.config_label)
        .map_err(|error| error.to_string())
}

/// Called before threads: preparing credentials scrubs the launch environment.
pub(crate) fn prepare(product: &'static Product) -> Result<CredentialStore, String> {
    wallet(product)?.prepare()
}

pub(crate) fn list(store: &Mutex<CredentialStore>, product: &'static Product) -> AccountList {
    AccountList {
        accounts: accounts::entries(&store.lock_ignore_poison())
            .into_iter()
            .map(Account::from)
            .collect(),
        vault: Keychain::for_app(product.app).vault().to_string(),
        protocols: identity::protocols()
            .into_iter()
            .map(str::to_string)
            .collect(),
    }
}

pub(crate) struct Selected {
    pub(crate) account: ProviderAccount,
    pub(crate) label: String,
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
}

/// Resolve by account id, never by the non-unique display label; release before slow work.
pub(crate) fn select_account(
    store: &Mutex<CredentialStore>,
    choice: Choice,
    product: &'static Product,
) -> Result<Selected, String> {
    let store = store.lock_ignore_poison();
    let available = store.available();
    if available.is_empty() {
        let logins: Vec<String> = product
            .logins
            .iter()
            .map(|login| login.service().name.as_str().to_string())
            .collect();
        let message = if logins.is_empty() {
            "no assistant account is set up on this computer: ask whoever administers this \
             computer to set a provider API key (ANTHROPIC_API_KEY, OPENAI_API_KEY, …)"
                .to_string()
        } else {
            format!(
                "no assistant account is set up on this computer: sign in with {} on the \
                 opening screen, or ask whoever administers this computer to set a \
                 provider API key (ANTHROPIC_API_KEY, OPENAI_API_KEY, …)",
                logins.join(" or ")
            )
        };
        return Err(message);
    }
    let Choice {
        account,
        model,
        effort,
    } = choice;
    let account = resolve_account(&account, &available)
        .ok_or("the chosen account is no longer available on this computer")?;
    let label = identity::label(&account, &available);
    drop(store);
    Ok(Selected {
        account,
        label,
        model,
        effort,
    })
}
