//! The computer's own credential manager, behind one type.
//!
//! The macOS Keychain, the Windows Credential Manager, or the freedesktop
//! Secret Service, reached through a [`keyring`] entry named
//! `(app, account-id)` — so synod's Anthropic key and exarch's are two
//! entries, as their config directories are two directories ([`App`]).  A
//! built-in service's key is filed under its name, such as `anthropic`; a
//! declared one's under its name and address, since two projects may give one
//! name two of them. A `ChatGPT` login holds no key and never reaches this store.
//! An MCP server's token has its address for id, which no service name can be,
//! since [`ServiceName::declared`](super::identity::ServiceName) refuses a colon.
//!
//! A headless box has no credential manager, and asking it is an error,
//! not a lie to paper over: [`Keychain::vault`] answers where secrets on
//! *this* computer actually land, so the window can say so rather than
//! implying a protection that is not there.  The fallback is an owner-only
//! file in the app's folder of credentials, replaced whole as a
//! [`Visibility::Secret`] [`OwnDir::store`]: it is made again owner-only
//! whatever was there, and a crash leaves the old file or the new.
//!
//! An entry holds the address that its key was saved for, a line break and the
//! key, so no key can be read for another address, and the two change as one.
//!
//! Nothing here reads or writes the environment: a key from the
//! environment is [`super::credential`]'s business, and outranks this one.

use crate::app::App;
use crate::file_lock::FileLock;
use crate::provider::credential::Secret;
use ral_core::own::{OwnDir, OwnError};
use ral_core::path::{Visibility, XdgKind, shown};
use std::collections::BTreeMap;
use std::fs::TryLockError;
use std::path::PathBuf;
use std::time::Duration;

pub(super) const FALLBACK_FILE: &str = "keys.json";
pub(super) const LOCK_FILE: &str = "accounts.lock";

/// One app's provider keys, in this computer's credential manager.
#[derive(Clone, Copy)]
pub struct Keychain {
    app: App,
}

impl Keychain {
    #[must_use]
    pub const fn for_app(app: App) -> Self {
        Self { app }
    }

    /// Where this computer keeps the keys, as the end of the sentence "stored in …".
    pub fn vault(self) -> String {
        if Self::has_credential_manager() {
            return OS_VAULT_NAME.into();
        }
        self.fallback_path().map_or_else(
            || "an owner-only file, but this process has no state directory to put it in".into(),
            |path| format!("the file {}", shown(path)),
        )
    }

    /// The key saved under `id`, or `None` when none is. One that was not saved for `address`
    /// is an error within, saying what to do.
    ///
    /// # Errors
    /// A sentence naming the vault that cannot say whether it holds one.
    pub fn read(self, id: &str, address: &str) -> Result<Option<Result<Secret, String>>, String> {
        let kept = match self.entry(id)? {
            Some(entry) => match entry.get_password() {
                Err(keyring::Error::NoEntry) => None,
                kept => {
                    Some(kept.map_err(|e| format!("could not read a key in {OS_VAULT_NAME}: {e}"))?)
                }
            },
            None => self.read_fallback()?.remove(id),
        };
        Ok(kept.map(|kept| {
            kept.rsplit_once('\n')
                .filter(|(saved_for, _)| *saved_for == address)
                .and_then(|(_, key)| Secret::key(key))
                .ok_or_else(|| {
                    format!(
                        "the key saved for {id} is not used, since it was not saved for {address}: \
                         type it again, or clear it, where the accounts are listed (an MCP token: \
                         with `exarch login` and `exarch logout`)"
                    )
                })
        }))
    }

    /// Keep `key` for the service `id` at `address`, replacing whatever was there.
    ///
    /// # Errors
    /// Returns a plain sentence naming the vault that refused it — a locked
    /// keychain, a read-only state directory, a fallback file that cannot be
    /// read and so is not written over — never a bare error code.
    pub fn store(self, id: &str, address: &str, key: &Secret) -> Result<(), String> {
        self.keep(id, Some(&format!("{address}\n{}", key.expose())))
    }

    /// Forget `id`'s key.  Forgetting one that was never kept is not an
    /// error: the user asked for it to be gone, and it is.
    ///
    /// # Errors
    /// Returns a plain sentence if the vault held the key and would not
    /// give it up, or if the fallback file cannot be read and so is not
    /// written over.
    pub fn forget(self, id: &str) -> Result<(), String> {
        self.keep(id, None)
    }

    /// Make `kept` the key of `id`, or keep none. A credential manager is changed only once the
    /// file holds no key for `id`, so that no older one outlives a newer.
    fn keep(self, id: &str, kept: Option<&str>) -> Result<(), String> {
        let manager = self.entry(id)?;
        let _lock = self.lock()?;
        let mut keys = self.read_fallback()?;
        let filed = kept.filter(|_| manager.is_none());
        let old = match filed {
            Some(key) => keys.insert(id.to_string(), key.to_string()),
            None => keys.remove(id),
        };
        if filed.is_some() || old.is_some() {
            self.write_fallback(&keys)?;
        }
        let Some(entry) = manager else {
            return Ok(());
        };
        let change = || {
            let (verb, done) = match kept {
                Some(key) => ("keep", entry.set_password(key)),
                None => match entry.delete_credential() {
                    Err(keyring::Error::NoEntry) => ("forget", Ok(())),
                    done => ("forget", done),
                },
            };
            done.map_err(|e| format!("could not {verb} the {id} key in {OS_VAULT_NAME}: {e}"))
        };
        let synced = self.state().and_then(|state| state.sync());
        synced.map_err(String::from).and_then(|()| change()).map_err(|why| {
            let Some(old) = old else {
                return why;
            };
            keys.insert(id.to_string(), old);
            match self.write_fallback(&keys) {
                Ok(()) => why,
                Err(lost) => format!(
                    "{why}; and the key that {FALLBACK_FILE} held for it is lost, since it could \
                     not be put back: {lost}"
                ),
            }
        })
    }

    /// This app's entry for `id`, or `None` on a computer with no
    /// credential manager — the one place the fallback branch is decided,
    /// and decided by the same question [`Self::vault`] answers.
    ///
    /// # Errors
    /// A computer that *has* a credential manager but will not open this
    /// entry is a failure to report, not a reason to demote the secret to a
    /// file while the window goes on claiming the keychain has it.
    fn entry(self, id: &str) -> Result<Option<keyring::Entry>, String> {
        if !Self::has_credential_manager() {
            return Ok(None);
        }
        keyring::Entry::new(self.app.name(), id)
            .map(Some)
            .map_err(|e| format!("could not reach {OS_VAULT_NAME} for the {id} key: {e}"))
    }

    fn has_credential_manager() -> bool {
        // No test asks the vault of whoever runs it, nor does a program that one starts.
        !cfg!(any(test, feature = "test-util")) && keyring::Entry::store_status().is_ok()
    }

    /// Where this app's keys land with no credential manager to hold them,
    /// as a spelling: `None` where the host names no state base.
    pub(crate) fn fallback_path(self) -> Option<PathBuf> {
        self.app
            .xdg_dir(XdgKind::State)
            .map(|dir| dir.join(super::CREDENTIALS).join(FALLBACK_FILE))
    }

    /// The fallback file's keys, an empty map where there is no file.
    ///
    /// # Errors
    /// UI-rendered failure when the state directory or its key map cannot be
    /// read. A caller that writes the map back stops here: a
    /// file that could not be read is never written over.
    fn read_fallback(self) -> Result<BTreeMap<String, String>, String> {
        Ok(self.state()?.load(FALLBACK_FILE)?.unwrap_or_default())
    }

    fn write_fallback(self, keys: &BTreeMap<String, String>) -> Result<(), String> {
        Ok(self
            .state()?
            .store(FALLBACK_FILE, keys, Visibility::Secret)?)
    }

    /// Keep every other process from this app's account files, each of which is
    /// read, changed and written back whole.
    pub(crate) fn lock(self) -> Result<FileLock, String> {
        // Where an earlier version takes it, which changes the same declarations.
        let state = self.app.own(XdgKind::State)?;
        // A window waits meanwhile, and a change takes no time.
        let limit = Duration::from_secs(1);
        FileLock::within(limit, state.open_write(LOCK_FILE)?).map_err(|error| match error {
            TryLockError::WouldBlock => format!(
                "another program is changing the accounts, or holds {}: try again, or close it",
                shown(state.path().join(LOCK_FILE))
            ),
            TryLockError::Error(error) => format!("could not lock the account files: {error}"),
        })
    }

    /// Where the fallback file lives.
    fn state(self) -> Result<OwnDir, OwnError> {
        super::credentials_dir(self.app)
    }
}

#[cfg(target_os = "macos")]
pub(crate) const OS_VAULT_NAME: &str = "the macOS Keychain";
#[cfg(target_os = "windows")]
pub(crate) const OS_VAULT_NAME: &str = "the Windows Credential Manager";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) const OS_VAULT_NAME: &str = "this computer's password manager";
