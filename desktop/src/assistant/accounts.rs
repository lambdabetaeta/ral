//! Environment keys outrank saved keys; endpoint declarations contain no keys.

use crate::product::Product;
use crate::wire::{Account, AccountList, Choice};
use exarch::provider::accounts;
use exarch::provider::credential::CredentialStore;
use exarch::provider::identity;
use exarch::provider::keychain::Keychain;
use exarch::provider::models::resolve_account;
use exarch::provider::{self, Pick, Tuning};
use exarch::wallet::{Unread, Wallet};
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

pub(crate) fn list(
    store: &Mutex<CredentialStore>,
    product: &'static Product,
    unread: Unread,
) -> AccountList {
    let mut entries = accounts::entries(&store.lock_ignore_poison());
    // The signed-in accounts first; the sort is stable.
    entries.sort_by_key(|entry| entry.login.is_none());
    AccountList {
        accounts: entries.into_iter().map(Account::from).collect(),
        vault: Keychain::for_app(product.app).vault().to_string(),
        protocols: identity::protocols()
            .into_iter()
            .map(str::to_string)
            .collect(),
        unread: unread.into_iter().collect(),
    }
}

/// Resolve by account id, never by the non-unique display label; release before slow work.
pub(crate) fn select_account(
    store: &Mutex<CredentialStore>,
    choice: Choice,
    product: &'static Product,
) -> Result<Pick, String> {
    let store = store.lock_ignore_poison();
    let available = store.available();
    if available.is_empty() {
        let logins: Vec<String> = product
            .logins
            .iter()
            .map(|login| login.title().to_string())
            .collect();
        let message = if logins.is_empty() {
            "no assistant account is set up on this computer: ask whoever administers this \
             computer to set a provider API key (ANTHROPIC_API_KEY, OPENAI_API_KEY, …)"
                .to_string()
        } else {
            format!(
                "no assistant account is set up on this computer: sign in with {} under \
                 Accounts, or ask whoever administers this computer to set a provider API \
                 key (ANTHROPIC_API_KEY, OPENAI_API_KEY, …)",
                logins.join(" or ")
            )
        };
        return Err(message);
    }
    let Choice {
        account,
        model,
        effort,
        via,
    } = choice;
    let account = resolve_account(&account, &available)
        .ok_or("the chosen account is no longer available on this computer")?;
    drop(store);
    Ok(Pick {
        choice: provider::Choice {
            account,
            model,
            via,
        },
        tuning: Tuning::at(effort.as_deref())?,
    })
}
