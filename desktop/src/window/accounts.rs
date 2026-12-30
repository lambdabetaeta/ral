//! Account commands use ids, return no keys, and refresh the menu after writes.

use super::state::{Accounts, CurrentConversation, SignIn};
use crate::assistant::accounts;
use crate::assistant::attend::Request;
use crate::desktop_app::DesktopApp;
use crate::page::messages::{AccountList, SignInStep};
use exarch::account_store::{AccountStore, StoreErrors, Writing};
use exarch::provider::identity::Login;
use exarch::provider::{self, ProviderStores, oauth};
use ral_core::sync::LockExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter as _, Manager, State};

/// Tells what is known; `anew` reads the stores first, and tells of one which does not answer.
#[tauri::command]
pub(crate) async fn list_accounts(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    anew: bool,
) -> Result<AccountList, String> {
    let stores = accounts_state.resolved()?.clone();
    let (account_store, desktop) = (app.state::<AccountStore>().inner().clone(), *desktop);
    let listed = tauri::async_runtime::spawn_blocking(move || {
        let unread = if anew {
            account_store.refresh(&stores.store)
        } else {
            StoreErrors::new()
        };
        accounts::list(&stores.store, desktop, unread)
    });
    listed.await.map_err(|why| why.to_string())
}

#[tauri::command]
pub(crate) async fn save_key(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    account: String,
    endpoint: String,
    key: String,
) -> Result<AccountList, String> {
    changed(app, accounts_state, *desktop, move |stores, tell| {
        stores.set_key(&account, &endpoint, &key)?;
        tell(key.trim().is_empty().then_some(account));
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn forget_key(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    account: String,
) -> Result<AccountList, String> {
    changed(app, accounts_state, *desktop, move |stores, tell| {
        stores.forget_key(&account)?;
        tell(Some(account));
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn save_endpoint(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    name: String,
    endpoint: String,
    protocol: String,
    key: String,
) -> Result<AccountList, String> {
    changed(app, accounts_state, *desktop, move |stores, tell| {
        let added = stores.add_endpoint(&name, &endpoint, &protocol, &key);
        tell(None);
        added
    })
    .await
}

#[tauri::command]
pub(crate) async fn forget_endpoint(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    account: String,
) -> Result<AccountList, String> {
    changed(app, accounts_state, *desktop, move |stores, tell| {
        stores.undeclare(&account)?;
        tell(Some(account.clone()));
        stores.forget_key(&account)
    })
    .await
}

/// Has the conversation's own program read the accounts anew, and use `gone` no more.
fn tell(app: &AppHandle, gone: Option<String>) {
    if let Some(running) = app
        .state::<CurrentConversation>()
        .0
        .lock_ignore_poison()
        .as_ref()
    {
        let _ = running.ask(Request::Accounts(gone));
    }
}

/// Make `change` and read the stores again, on a thread that may wait for a vault.
async fn changed(
    app: AppHandle,
    accounts_state: State<'_, Accounts>,
    desktop: &'static DesktopApp,
    change: impl FnOnce(&Writing<'_>, &dyn Fn(Option<String>)) -> Result<(), String> + Send + 'static,
) -> Result<AccountList, String> {
    let provider_stores = accounts_state.resolved()?.clone();
    let account_store = app.state::<AccountStore>().inner().clone();
    let made = tauri::async_runtime::spawn_blocking(move || {
        let (done, unread) = account_store.change(&provider_stores.store, |stores| {
            change(stores, &|gone| tell(&app, gone))
        });
        let list = accounts::list(&provider_stores.store, desktop, unread);
        refresh_menu_async(&app, provider_stores);
        done.map(|()| list)
    });
    made.await.map_err(|why| why.to_string())?
}

#[tauri::command]
pub(crate) fn sign_in(
    app: AppHandle,
    state: State<'_, SignIn>,
    accounts: State<'_, Accounts>,
    desktop: State<'_, &'static DesktopApp>,
    service: crate::page::messages::SignInService,
    method: Option<crate::page::messages::SignInMethod>,
    account: Option<String>,
) -> Result<(), String> {
    let stores = accounts.resolved()?.clone();
    let login: Login = service.into();
    if !desktop.logins.contains(&login) {
        let offered: Vec<&str> = (desktop.logins.iter()).map(|login| login.title()).collect();
        return Err(format!(
            "{} does not sign in to {}; it signs in to {}.",
            desktop.product.name,
            login.title(),
            if offered.is_empty() {
                "no service".to_string()
            } else {
                offered.join(" or ")
            }
        ));
    }
    // `login_flow` refuses a method the service lacks, naming the one it has.
    let method = method.map_or_else(|| oauth::methods(login)[0], Into::into);
    let sign_in = match account {
        None => oauth::SignIn::New(login, method),
        Some(id) => {
            oauth::SignIn::Renew(oauth::renewal_by_id(&oauth::stored()?, login, &id)?, method)
        }
    };

    let cancel = {
        let mut held = state.0.lock_ignore_poison();
        if held.is_some() {
            return Err("A sign-in is already in progress.".to_string());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *held = Some(Arc::clone(&cancel));
        cancel
    };

    let flag = Arc::clone(&cancel);
    let sign = move || {
        let stepping = app.clone();
        let outcome = oauth::login_flow(
            &sign_in,
            |phase| {
                let _ = stepping.emit(crate::page::ipc::SIGN_IN_STEP, SignInStep::from(phase));
            },
            &cancel,
        );

        // Before the vault, which may hang, and before announcing, so that a retry cannot collide
        // with its predecessor's flag.
        release(&app.state::<SignIn>(), &cancel);

        let admitted = outcome.and_then(|(token, replaced)| {
            tell(&app, None);
            app.state::<AccountStore>().refresh(&stores.store);
            let (_, label) = provider::named(&stores.store, &token)?;
            // Publish the live model listing before announcing sign-in completion.
            refresh_menu_now(&app, &stores);
            Ok(crate::page::messages::SignInDone::SignedIn { label, replaced })
        });
        let done =
            admitted.unwrap_or_else(|reason| crate::page::messages::SignInDone::Failed { reason });
        let _ = app.emit(crate::page::ipc::SIGN_IN_DONE, done);
    };
    let spawned = std::thread::Builder::new().spawn(sign);
    spawned.map(drop).map_err(|why| {
        release(&state, &flag);
        format!("The sign-in cannot begin, for want of a thread: {why}")
    })
}

#[tauri::command]
pub(crate) fn cancel_sign_in(state: State<'_, SignIn>) {
    if let Some(cancel) = state.0.lock_ignore_poison().as_ref() {
        cancel.store(true, Ordering::Release);
    }
}

/// Clear only this attempt's flag; an older flow must not clear a newer one.
fn release(state: &SignIn, cancel: &Arc<AtomicBool>) {
    let mut held = state.0.lock_ignore_poison();
    if held.as_ref().is_some_and(|held| Arc::ptr_eq(held, cancel)) {
        *held = None;
    }
}

pub(crate) fn refresh_menu_now(app: &AppHandle, stores: &ProviderStores) {
    let ProviderStores {
        engine,
        store,
        catalog,
    } = stores;
    // The menu says which models reason.
    engine.await_pricing();
    let menu = crate::assistant::menu::refresh_menu(store, catalog);
    let _ = app.emit(crate::page::ipc::MODELS_REFRESHED, menu);
}

pub(crate) fn refresh_menu_async(app: &AppHandle, stores: ProviderStores) {
    let app = app.clone();
    // A menu that cannot be refreshed stays as it is.
    drop(std::thread::Builder::new().spawn(move || refresh_menu_now(&app, &stores)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_releases_only_its_own_flag() {
        let state = SignIn::default();
        let older = Arc::new(AtomicBool::new(false));
        let newer = Arc::new(AtomicBool::new(false));
        *state.0.lock_ignore_poison() = Some(Arc::clone(&newer));

        release(&state, &older);
        let held = state.0.lock_ignore_poison();
        assert!(held.as_ref().is_some_and(|held| Arc::ptr_eq(held, &newer)));
        drop(held);

        release(&state, &newer);
        assert!(state.0.lock_ignore_poison().is_none());
    }
}
