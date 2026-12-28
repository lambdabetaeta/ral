//! The settings in which exarch and Synod differ, apart from their interfaces.

use crate::account_store::{AccountStore, StoreErrors};
use crate::app::{App, EXARCH, Scratch};
use crate::policy::{Profile, profile_grant};
use crate::provider::credential::CredentialStore;
use crate::record::ShellLocation;
#[cfg(feature = "vm")]
use crate::vm::Folder;
use crate::{cli, config, net_policy};
use guest_abi::egress::NetPolicy;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::path::CwdPath;
#[cfg(feature = "vm")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// Where a product's shells run, and over what.
#[derive(Clone, Copy)]
pub enum Shells {
    /// Exarch's: wherever the command line says, working in the launch directory.
    LaunchDirectory,
    /// An app's, over the folders that it is given: in a machine, or here under this sandbox.
    Folders(Workspace),
    /// An app's, over the folders that it is given, only in its own machine.
    MachineOnly,
}

impl Shells {
    /// Whether it works in the folders that it is given.
    pub(crate) const fn is_app(self) -> bool {
        !matches!(self, Self::LaunchDirectory)
    }
}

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
    /// Which folders may be shared.
    #[cfg(feature = "vm")]
    pub admit: fn(&Path) -> Result<Folder, String>,
    pub shells: Shells,
    /// Else its grants are its own.
    pub takes_base: bool,
    pub vm_ceiling: fn(Profile) -> Result<Grant, String>,
    /// The machine's network policy.
    pub net_policy: fn(Profile) -> Result<NetPolicy, String>,
    /// The system prompt: from exarch's own, or in its place.
    pub prompt: fn(&Write<'_>) -> Result<String, String>,
}

impl Product {
    /// Where the shells of `launch` are to run.
    ///
    /// # Errors
    /// It names a location that this product does not work in.
    pub(crate) fn location(&self, launch: &cli::Launch) -> Result<ShellLocation, String> {
        match (self.shells, launch.location()) {
            (Shells::MachineOnly, ShellLocation::At(_) | ShellLocation::Chat) => Err(format!(
                "{} takes no --at and no --chat: it works only in its virtual machine",
                self.name
            )),
            (Shells::MachineOnly, _) => Ok(ShellLocation::Machine),
            (_, location) => Ok(location),
        }
    }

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
    #[cfg(feature = "vm")]
    admit: Folder::admit,
    shells: Shells::LaunchDirectory,
    takes_base: true,
    vm_ceiling: |profile| profile_grant(profile).map_err(|why| why.plain()),
    net_policy: net_policy::for_profile,
    prompt: |own| own(),
};
