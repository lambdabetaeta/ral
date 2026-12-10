pub mod grant;
pub mod prompt;

use desktop::{Product, RuntimeMode, Runtimes, TerritoryPolicy};
use exarch::provider::identity::Login;
use ral_core::egress::NetPolicy;
use vm_manager::RootfsFlavor;

pub const PRODUCT: Product = Product {
    name: "Synod",
    tagline: "Work together in your folders — with an honest report of what changed.",
    app: exarch::app::SYNOD,
    config_file: "providers.ral",
    config_label: "provider settings",
    territory: TerritoryPolicy::StrictOffice,
    rootfs: RootfsFlavor::Office,
    live_pages: true,
    diff_review: false,
    mid_session_model_switch: false,
    runtimes: Runtimes::Fixed(RuntimeMode::Vm),
    profiles: &[],
    logins: &[Login::Chatgpt],
    vm_ceiling: |_| Ok(grant::vm_ceiling().into()),
    net_policy: |opts| match opts.runtime {
        RuntimeMode::Vm => exarch::net_policy::load(),
        RuntimeMode::Host => Ok(NetPolicy::offline()),
    },
    vm_prompt: prompt::assemble_vm,
    host_workspace: |_, shared, scratch| grant::host_stack(shared, scratch),
    host_prompt: prompt::assemble_host,
};

#[must_use]
pub fn product() -> &'static Product {
    &PRODUCT
}
