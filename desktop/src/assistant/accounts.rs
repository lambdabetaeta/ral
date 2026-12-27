//! Environment keys outrank saved keys; endpoint declarations contain no keys.

use crate::desktop_app::DesktopApp;
use crate::page::messages::{Account, AccountList};
use exarch::account_store::Unread;
use exarch::provider::accounts;
use exarch::provider::credential::CredentialStore;
use exarch::provider::identity;
use exarch::provider::keychain::Keychain;
use ral_core::sync::LockExt;
use std::sync::Mutex;

pub(crate) fn list(
    store: &Mutex<CredentialStore>,
    desktop: &'static DesktopApp,
    unread: Unread,
) -> AccountList {
    let mut entries = accounts::entries(&store.lock_ignore_poison());
    // The signed-in accounts first; the sort is stable.
    entries.sort_by_key(|entry| entry.login.is_none());
    AccountList {
        accounts: entries.into_iter().map(Account::from).collect(),
        vault: Keychain::for_app(desktop.product.app).vault().to_string(),
        protocols: identity::protocols()
            .into_iter()
            .map(str::to_string)
            .collect(),
        unread: unread.into_iter().collect(),
    }
}
