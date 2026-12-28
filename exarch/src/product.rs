//! The settings in which exarch and Synod differ, apart from their interfaces.

use crate::account_store::{AccountStore, StoreErrors};
use crate::app::{App, EXARCH, Scratch};
use crate::policy::{Profile, profile_grant};
use crate::provider::credential::CredentialStore;
#[cfg(feature = "vm")]
use crate::vm::Folder;
use crate::{config, net_policy};
use guest_abi::egress::NetPolicy;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::path::CwdPath;
#[cfg(feature = "vm")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// The sandbox of shells here over the folders given, each with whether it is read-only, and where
/// they start.
pub type Workspace =
    fn(Profile, &[(PathBuf, bool)], &Scratch) -> Result<(GrantStack, CwdPath), String>;

/// A function that writes a system prompt.
pub type Write<'a> = dyn Fn() -> Result<String, String> + 'a;

pub struct Product {
    pub name: &'static str,
    /// Its directories, logs and keychain.
    pub app: App,
    pub config_file: &'static str,
    pub config_label: &'static str,
    #[cfg(feature = "vm")]
    pub rootfs: vm_manager::RootfsFlavor,
    /// How long an exarchate with no window and nothing to do lives, unless told otherwise.
    pub exarchate_idle: Duration,
    /// It works on the computer only where no machine can run.
    pub only_in_machine: bool,
    /// Which folders may be shared.
    #[cfg(feature = "vm")]
    pub admit: fn(&Path) -> Result<Folder, String>,
    /// Of an app, which works in the folders that it is given; exarch has none, and works in the
    /// launch directory under what the command line says.
    pub workspace: Option<Workspace>,
    /// Else its grants are its own.
    pub takes_base: bool,
    pub vm_ceiling: fn(Profile) -> Result<Grant, String>,
    /// The machine's network policy.
    pub net_policy: fn(Profile) -> Result<NetPolicy, String>,
    /// The system prompt, of shells here at the directory given or else in a machine: from exarch's
    /// own, or in its place.
    pub prompt: fn(Option<&CwdPath>, &Write<'_>) -> Result<String, String>,
}

impl Product {
    /// Open the product's account store.
    ///
    /// # Errors
    /// The host names no configuration directory.
    pub fn account_store(&self) -> Result<AccountStore, String> {
        AccountStore::of(self.app, self.config_file, self.config_label)
            .map_err(|why| why.to_string())
    }

    /// [`AccountStore::refresh`] of `store`.
    pub(crate) fn reread(&self, store: &Mutex<CredentialStore>) -> StoreErrors {
        (self.account_store()).map_or_else(
            |why| [why].into(),
            |account_store| account_store.refresh(store),
        )
    }
}

/// Exarch's own.
pub const EXARCH_PRODUCT: Product = Product {
    name: "Exarch",
    app: EXARCH,
    config_file: config::CONFIG_FILE,
    config_label: config::LABEL,
    #[cfg(feature = "vm")]
    rootfs: vm_manager::RootfsFlavor::Dev,
    exarchate_idle: Duration::from_hours(7 * 24),
    only_in_machine: false,
    #[cfg(feature = "vm")]
    admit: Folder::admit,
    workspace: None,
    takes_base: true,
    vm_ceiling: |profile| profile_grant(profile).map_err(|why| why.plain()),
    net_policy: net_policy::for_profile,
    prompt: |_, own| own(),
};
