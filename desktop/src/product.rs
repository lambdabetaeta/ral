//! Static product configuration linking `synod` and `exarch-gui` to the shared shell.

use exarch::app::{App, Scratch};
use exarch::policy::Base;
use exarch::provider::identity::Login;
use ral_core::authority::policy::GrantStack;
use ral_core::data::FOValue;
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
    /// Developer workspace discipline: refuse `/` and overlaps, respect ignore files when walking.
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

/// Wire-safe identifier for exarch's six built-in capability profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "kebab-case")]
pub enum ProfileId {
    Reasonable,
    EditOnly,
    ReadOnly,
    Minimal,
    Confined,
    Dangerous,
}

impl ProfileId {
    pub fn base(self) -> Base {
        match self {
            Self::Reasonable => Base::Reasonable,
            Self::EditOnly => Base::EditOnly,
            Self::ReadOnly => Base::ReadOnly,
            Self::Minimal => Base::Minimal,
            Self::Confined => Base::Confined,
            Self::Dangerous => Base::Dangerous,
        }
    }

    pub fn as_str(self) -> &'static str {
        self.base().into()
    }
}

/// UI metadata for a selectable capability profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileDescriptor {
    pub id: ProfileId,
    pub label: &'static str,
    pub summary: &'static str,
}

/// Launch configuration sent by the UI when starting a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub struct StartOptions {
    pub runtime: RuntimeMode,
    pub profile: Option<ProfileId>,
}

/// Active shared folders keyed by guest mount name.
pub type Shared = BTreeMap<FolderName, Share>;

pub type HostWorkspaceFn =
    fn(&StartOptions, &Shared, &Scratch) -> Result<(GrantStack, CwdPath), String>;
pub type HostPromptFn = fn(&StartOptions, &Shared, &GrantStack, &CwdPath) -> Result<String, String>;

/// Plain static product descriptor implemented by `synod` and `exarch-gui`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "five independent compile-time switches on the static Product table"
)]
pub struct Product {
    pub slug: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub app: App,
    pub config_file: &'static str,
    pub config_label: &'static str,
    pub territory: TerritoryPolicy,
    pub rootfs: RootfsFlavor,
    pub live_pages: bool,
    pub diff_review: bool,
    pub mid_session_model_switch: bool,
    pub default_runtime: RuntimeMode,
    pub default_profile: Option<ProfileId>,
    pub profiles: &'static [ProfileDescriptor],
    pub logins: &'static [Login],
    pub think_tool: bool,
    pub allow_schedule: bool,
    pub vm_ceiling: fn(&StartOptions) -> Result<FOValue, String>,
    pub host_workspace: HostWorkspaceFn,
    pub vm_prompt: fn(&StartOptions, &Shared) -> Result<String, String>,
    pub host_prompt: HostPromptFn,
    pub net_policy: fn(&StartOptions) -> Result<NetPolicy, String>,
}

impl Product {
    /// Resolve the active profile for `options`, falling back to `self.default_profile`.
    pub fn effective_profile(&self, options: &StartOptions) -> Option<ProfileId> {
        options.profile.or(self.default_profile)
    }

    /// Whether every folder in this session must stay read-only.
    pub fn forces_read_only(&self, options: &StartOptions) -> bool {
        matches!(self.effective_profile(options), Some(ProfileId::ReadOnly))
    }

    /// Validate that `options.profile` is permitted by `self.profiles`, normalizing defaults.
    ///
    /// # Errors
    /// Fails when `options` names a profile that this product does not offer.
    pub fn normalize_options(&self, options: StartOptions) -> Result<StartOptions, String> {
        if self.profiles.is_empty() {
            if options.profile.is_some() {
                return Err(format!("{} does not take a capability profile.", self.name));
            }
            return Ok(options);
        }
        let chosen = self.effective_profile(&options).ok_or_else(|| {
            format!(
                "{} requires a capability profile, and none was configured.",
                self.name
            )
        })?;
        if !self.profiles.iter().any(|p| p.id == chosen) {
            return Err(format!(
                "{} does not offer the '{}' capability profile.",
                self.name,
                chosen.as_str()
            ));
        }
        Ok(StartOptions {
            runtime: options.runtime,
            profile: Some(chosen),
        })
    }

    /// Whether `login` is enabled for this product.
    pub fn allows_login(&self, login: Login) -> bool {
        self.logins.contains(&login)
    }
}
