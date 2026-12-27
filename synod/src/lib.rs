mod admission;
pub mod grant;
pub mod prompt;

use desktop::{House, Product, RuntimeMode, Runtimes};
use exarch::provider::identity::Login;
use ral_core::egress::NetPolicy;
use vm_manager::RootfsFlavor;

pub const PRODUCT: Product = Product {
    name: "Synod",
    tagline: "Work together in your folders.",
    app: exarch::app::SYNOD,
    config_file: "providers.ral",
    config_label: "provider settings",
    house: House {
        admit: |path| admission::admit_documents(path, "Synod"),
        host_workspace: |_, shared, scratch| grant::host_stack(shared, scratch),
        host_prompt: |_, _, _, cwd| prompt::assemble_host(cwd),
    },
    rootfs: RootfsFlavor::Office,
    live_pages: true,
    mid_session_model_switch: false,
    runtimes: Runtimes::Fixed(RuntimeMode::Vm),
    profiles: &[],
    logins: &[Login::Chatgpt],
    vm_ceiling: |_| Ok(grant::vm_ceiling()),
    net_policy: |opts| match opts.runtime {
        RuntimeMode::Vm => exarch::net_policy::load(),
        RuntimeMode::Host => Ok(NetPolicy::offline()),
    },
    vm_prompt: prompt::assemble_vm,
};

#[must_use]
pub fn product() -> &'static Product {
    &PRODUCT
}
