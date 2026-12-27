mod admission;
pub mod grant;
pub mod prompt;

use desktop::DesktopApp;
use exarch::product::Product;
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
        only_in_machine: true,
        exarchate_idle: Duration::from_mins(5),
        admit: |path| admission::admit_documents(path, NAME),
        workspace: Some(|_, folders, scratch| grant::host_stack(folders, scratch)),
        takes_base: false,
        vm_ceiling: |_| Ok(grant::vm_ceiling()),
        net_policy: |_| exarch::net_policy::load(),
        prompt: |here, _| here.map_or_else(prompt::assemble_vm, prompt::assemble_host),
    },
    tagline: "Work together in your folders.",
    live_pages: true,
    mid_session_model_switch: false,
    profiles: &[],
    logins: &[Login::Chatgpt],
};
