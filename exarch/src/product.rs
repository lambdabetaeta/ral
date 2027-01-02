//! The settings in which exarch and Synod differ, apart from their interfaces.

use crate::account_store::AccountStore;
use crate::app::{App, EXARCH, Scratch};
use crate::config::{Run, Stated};
use crate::policy::{CapabilityFile, Profile, profile_grant};
use crate::record::ShellLocation;
#[cfg(feature = "vm")]
use crate::vm::Folder;
use crate::{cli, config, net_policy};
use guest_abi::egress::NetPolicy;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::own::{OwnDir, OwnError};
use ral_core::path::CwdPath;
use std::io::{self, IsTerminal};
#[cfg(feature = "vm")]
use std::path::Path;
use std::path::PathBuf;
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

/// The sandbox of shells here over the folders given, each with whether it is read-only, under what
/// the config files say, and where they start.
pub type Workspace = fn(
    Profile,
    &[(PathBuf, bool)],
    &Scratch,
    &[CapabilityFile],
) -> Result<(GrantStack, CwdPath), String>;

/// A function that writes a system prompt.
pub type Write<'a> = dyn Fn() -> Result<String, String> + 'a;

pub struct Product {
    pub name: &'static str,
    /// Its directories, logs and keychain.
    pub app: App,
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
    /// It names a location that this product does not work in, a machine that this computer cannot
    /// run, or, on Windows, a place. An undeclared place, and any machine in a build without the
    /// `vm` feature, are refused later, where the shells would start.
    pub(crate) fn location(&self, launch: &cli::Launch) -> Result<ShellLocation, String> {
        match (self.shells, launch.location()) {
            (Shells::MachineOnly, ShellLocation::At(_) | ShellLocation::Chat) => Err(format!(
                "{} takes no --at and no --chat: it works only in its virtual machine",
                self.name
            )),
            (Shells::MachineOnly, _) | (_, ShellLocation::Machine) => {
                #[cfg(feature = "vm")]
                self.machine()?;
                Ok(ShellLocation::Machine)
            }
            #[cfg(not(unix))]
            (_, ShellLocation::At(name)) => {
                self.account_store().place(&name)?;
                Ok(ShellLocation::At(name))
            }
            (_, location) => Ok(location),
        }
    }

    /// The product's account store over its global file alone.
    #[must_use]
    pub fn account_store(&self) -> AccountStore {
        self.account_store_of(Ok(None), Run::Starting)
    }

    /// The account store over the global file and what was approved of a project's, whose folder of
    /// the app's state is `project`: the files as they are now, until it is restated.
    pub(crate) fn account_store_of(
        &self,
        project: Result<Option<OwnDir>, OwnError>,
        run: Run,
    ) -> AccountStore {
        self.over(self.global_config(run), project)
    }

    /// The account store for shells that work in `folder`, `None` for an app. Under a launch that
    /// `asks`, the project's file is first asked about, where somebody can answer.
    ///
    /// # Errors
    /// The question got no answer, or it could not be kept.
    pub(crate) fn accounts(
        &self,
        folder: Option<&CwdPath>,
        asks: Option<&cli::Launch>,
    ) -> Result<AccountStore, String> {
        let global = self.global_config(Run::Starting);
        // A broken global file ends the launch, once the keys are taken.
        if let (Some(folder), Some(launch), Ok(held)) = (folder, asks, &global)
            && io::stdin().is_terminal()
            && io::stderr().is_terminal()
        {
            let fits = |new| {
                let stated = held.iter().cloned().chain([new]).collect();
                (AccountStore::of(self.app, Ok(stated)).settings()).map(drop)
            };
            let (lines, out) = (&mut io::stdin().lock(), &mut io::stderr());
            config::change::ask(self.app, folder, launch.ask, fits, lines, out)?;
        }
        let project = folder.map(|folder| self.app.existing_project(folder.as_path()));
        Ok(self.over(global, project.transpose().map(Option::flatten)))
    }

    fn global_config(&self, run: Run) -> Result<Option<Stated>, String> {
        config::global(run, self.app, self.config_label)
    }

    fn over(
        &self,
        global: Result<Option<Stated>, String>,
        project: Result<Option<OwnDir>, OwnError>,
    ) -> AccountStore {
        let stated = global.and_then(|global| {
            let project = project.map_err(|why| why.to_string())?;
            let approved = config::change::approved(project.as_ref())?;
            Ok(global.into_iter().chain(approved).collect())
        });
        AccountStore::of(self.app, stated)
    }
}

/// Exarch's own.
pub const EXARCH_PRODUCT: Product = Product {
    name: "Exarch",
    app: EXARCH,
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
