pub mod grant;
pub mod prompt;

use desktop::{Product, RuntimeMode, TerritoryPolicy};
use exarch::provider::identity::Login;
use ral_core::egress::NetPolicy;
use std::collections::HashSet;
use vm_manager::RootfsFlavor;

pub const PRODUCT: Product = Product {
    slug: "synod",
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
    default_runtime: RuntimeMode::Vm,
    default_profile: None,
    profiles: &[],
    logins: &[Login::Chatgpt],
    think_tool: false,
    allow_schedule: false,
    vm_ceiling: |_| Ok(grant::vm_ceiling().into()),
    host_workspace: |_, shared, scratch| grant::host_stack(shared, scratch),
    vm_prompt: prompt::assemble_vm,
    host_prompt: prompt::assemble_host,
    net_policy: |opts| match opts.runtime {
        RuntimeMode::Vm => exarch::net_policy::load(),
        RuntimeMode::Host => Ok(NetPolicy {
            hosts: HashSet::new(),
            search: false,
        }),
    },
};

pub fn product() -> &'static Product {
    &PRODUCT
}
