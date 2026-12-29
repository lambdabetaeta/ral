//! Static product configuration linking `synod` and `exarch-gui` to the shared shell.

use exarch::policy::Profile;
use exarch::product::Product;
use exarch::provider::identity::Login;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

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

/// Launch configuration sent by the UI when starting a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub struct StartOptions {
    pub runtime: RuntimeMode,
    #[ts(as = "Option<crate::page::messages::ProfileId>")]
    pub profile: Option<Profile>,
}

/// A product's static description, handed to the shared shell.
pub struct DesktopApp {
    pub product: Product,
    pub tagline: &'static str,
    pub live_pages: bool,
    pub mid_session_model_switch: bool,
    /// The profiles offered, the first by default; empty when the product sets its own grants.
    pub profiles: &'static [Profile],
    pub logins: &'static [Login],
    /// Whether it opens exarchates of the places in `config.ral`.
    pub places: bool,
}
