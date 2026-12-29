mod admission;
pub mod grant;
pub mod prompt;

use desktop::DesktopApp;
use exarch::product::{Product, Shells};
use exarch::provider::identity::Login;
use std::time::Duration;
use vm_manager::RootfsFlavor;

const NAME: &str = "Synod";

pub const DESKTOP_APP: DesktopApp = DesktopApp {
    product: Product {
        name: NAME,
        app: exarch::app::SYNOD,
        config_file: "providers.ral",
        config_label: "provider settings",
        rootfs: RootfsFlavor::Office,
        exarchate_idle: Duration::from_mins(5),
        admit: |path| admission::admit_documents(path, NAME),
        shells: Shells::MachineOnly,
        takes_base: false,
        vm_ceiling: |_| Ok(grant::vm_ceiling()),
        net_policy: |_| exarch::net_policy::load(),
        prompt: |_| prompt::assemble(),
    },
    tagline: "Work together in your folders.",
    live_pages: true,
    mid_session_model_switch: false,
    profiles: &[],
    logins: &[Login::Chatgpt],
    places: false,
};
