//! Static product configuration linking `synod` and `exarch-gui` to the shared shell.

use exarch::app::{App, Scratch};
use exarch::policy::Profile;
use exarch::provider::identity::Login;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::egress::NetPolicy;
use ral_core::path::CwdPath;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;
use vm_manager::{FolderName, RootfsFlavor, Share};

/// Folder sharing discipline enforced when choosing and accounting workspace directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerritoryPolicy {
    /// Office-folder discipline: refuse home/ancestors/settings/hidden trees and count all files.
    StrictOffice,
    /// Developer workspace discipline: refuse `/` and overlaps; walk the work tree, honouring
    /// ignore files but keeping dotfiles.
    Workspace,
}

/// Execution substrate for a desktop conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMode {
    Vm,
    Host,
}

impl RuntimeMode {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Vm => "the machine",
            Self::Host => "this session",
        }
    }

    pub fn subject(self) -> &'static str {
        match self {
            Self::Vm => "The machine",
            Self::Host => "This session",
        }
    }
}

/// Where a product runs its conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtimes {
    /// Always this runtime; the window does not ask.
    Fixed(RuntimeMode),
    /// The window first asks where to run, with `default` marked.
    Offered { default: RuntimeMode },
}

impl Runtimes {
    pub const fn default_runtime(self) -> RuntimeMode {
        match self {
            Self::Fixed(mode) | Self::Offered { default: mode } => mode,
        }
    }

    pub const fn offered(self) -> bool {
        matches!(self, Self::Offered { .. })
    }
}

/// Launch configuration sent by the UI when starting a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub struct StartOptions {
    pub runtime: RuntimeMode,
    #[ts(as = "Option<crate::wire::ProfileId>")]
    pub profile: Option<Profile>,
}

impl StartOptions {
    /// Whether the profile forces every shared folder read-only.
    pub fn read_only(&self) -> bool {
        self.profile.is_some_and(Profile::confines_writes)
    }
}

/// Active shared folders keyed by guest mount name.
pub type Shared = BTreeMap<FolderName, Share>;

/// A product's static description, handed to the shared shell.
///
/// Every function receives options normalized by [`Product::normalize_options`]: `runtime` is one
/// `runtimes` grants, and `profile` is `Some` exactly when `profiles` is non-empty.
pub struct Product {
    pub name: &'static str,
    pub tagline: &'static str,
    /// Its directories, logs and keychain; its name keys the window's styling.
    pub app: App,
    pub config_file: &'static str,
    pub config_label: &'static str,
    pub territory: TerritoryPolicy,
    pub rootfs: RootfsFlavor,
    pub live_pages: bool,
    /// Whether the change report diffs each changed text file; without it no file's bytes are read.
    pub diff_review: bool,
    pub mid_session_model_switch: bool,
    pub runtimes: Runtimes,
    /// The profiles offered, the first by default; empty when the product sets its own grants.
    pub profiles: &'static [Profile],
    pub logins: &'static [Login],
    pub vm_ceiling: fn(&StartOptions) -> Result<Grant, String>,
    pub net_policy: fn(&StartOptions) -> Result<NetPolicy, String>,
    pub vm_prompt: fn(&StartOptions, &Shared) -> Result<String, String>,
    #[expect(
        clippy::type_complexity,
        reason = "every function field is spelled out alike, none behind an alias"
    )]
    pub host_workspace:
        fn(&StartOptions, &Shared, &Scratch) -> Result<(GrantStack, CwdPath), String>,
    pub host_prompt: fn(&StartOptions, &Shared, &GrantStack, &CwdPath) -> Result<String, String>,
}

impl Product {
    /// `options` with the runtime and profile this product runs it under: the profile asked for,
    /// or the default.
    ///
    /// # Errors
    /// Refuses a runtime this product does not grant, and a profile it does not offer.
    pub fn normalize_options(&self, options: StartOptions) -> Result<StartOptions, String> {
        let runtime = self.runtime(options.runtime, || {
            exarch::vm::available(self.app, self.rootfs)
        })?;
        let profile = match (self.profiles.first(), options.profile) {
            (None, None) => None,
            (None, Some(asked)) => {
                return Err(format!(
                    "{} sets its own permissions and takes no capability profile, so '{asked}' \
                     cannot be used.",
                    self.name
                ));
            }
            (Some(&default), None) => Some(default),
            (Some(_), Some(asked)) if self.profiles.contains(&asked) => Some(asked),
            (Some(_), Some(asked)) => {
                let offered: Vec<_> = self.profiles.iter().map(|b| format!("'{b}'")).collect();
                return Err(format!(
                    "{} does not offer the '{asked}' capability profile; it offers {}.",
                    self.name,
                    offered.join(", ")
                ));
            }
        };
        Ok(StartOptions { runtime, profile })
    }

    /// Any offered runtime; a fixed one alone, save that a fixed machine falls back to the host
    /// exactly when `vm` says it cannot run, as the window's bootstrap does.
    fn runtime(
        &self,
        asked: RuntimeMode,
        vm: impl FnOnce() -> Result<(), String>,
    ) -> Result<RuntimeMode, String> {
        match (self.runtimes, asked) {
            (Runtimes::Offered { .. }, _)
            | (Runtimes::Fixed(RuntimeMode::Vm), RuntimeMode::Vm)
            | (Runtimes::Fixed(RuntimeMode::Host), RuntimeMode::Host) => Ok(asked),
            (Runtimes::Fixed(RuntimeMode::Vm), RuntimeMode::Host) => match vm() {
                Err(_) => Ok(RuntimeMode::Host),
                Ok(()) => Err(format!(
                    "{name} works only in its own machine, and that machine can run on this \
                     computer now, so nothing was started. Quit and reopen {name} to work \
                     in the machine.",
                    name = self.name
                )),
            },
            (Runtimes::Fixed(RuntimeMode::Host), RuntimeMode::Vm) => Err(format!(
                "{} works only on this computer, never in a machine, so nothing was started.",
                self.name
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixture::{OFFICE, WORKSPACE};

    #[test]
    fn options_take_the_first_profile_by_default_and_refuse_one_not_offered() {
        let profiled = Product {
            profiles: &[Profile::Reasonable, Profile::ReadOnly],
            ..WORKSPACE
        };
        let ask = |product: &Product, profile| {
            product.normalize_options(StartOptions {
                runtime: RuntimeMode::Host,
                profile,
            })
        };
        let default = ask(&profiled, None).expect("the default profile");
        assert_eq!(default.profile, Some(Profile::Reasonable));
        assert!(!default.read_only());
        assert!(
            ask(&profiled, Some(Profile::ReadOnly))
                .expect("offered")
                .read_only()
        );
        let why = ask(&profiled, Some(Profile::Dangerous)).expect_err("not offered");
        assert!(
            why.contains("'dangerous'") && why.contains("'reasonable', 'read-only'"),
            "{why}"
        );
        let office = |profile| {
            OFFICE.normalize_options(StartOptions {
                runtime: RuntimeMode::Vm,
                profile,
            })
        };
        assert_eq!(office(None).expect("no profile").profile, None);
        assert!(office(Some(Profile::Reasonable)).is_err());
    }

    #[test]
    fn a_fixed_machine_runs_on_the_host_only_when_it_cannot_run() {
        let runs = || Ok(());
        let cannot = || Err("no hypervisor".to_string());
        assert_eq!(OFFICE.runtime(RuntimeMode::Vm, runs), Ok(RuntimeMode::Vm));
        assert_eq!(
            OFFICE.runtime(RuntimeMode::Host, cannot),
            Ok(RuntimeMode::Host)
        );
        let why = OFFICE
            .runtime(RuntimeMode::Host, runs)
            .expect_err("the machine can run");
        assert!(why.contains("only in its own machine"), "{why}");
        for asked in [RuntimeMode::Vm, RuntimeMode::Host] {
            assert_eq!(WORKSPACE.runtime(asked, runs), Ok(asked));
        }
    }
}
