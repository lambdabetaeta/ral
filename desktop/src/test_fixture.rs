use crate::assistant::ground::House;
use crate::folder::grant::admit_documents;
use crate::product::{Product, RuntimeMode, Runtimes};

/// An office product, as Synod is: stat-only accounts and no capability profiles.
pub(crate) const OFFICE: Product = Product {
    name: "Synod",
    tagline: "",
    app: exarch::app::SYNOD,
    config_file: "providers.ral",
    config_label: "provider settings",
    house: House {
        admit: |path| admit_documents(path, "Synod"),
        host_workspace: |_, _, _| Err(UNUSED.into()),
        host_prompt: |_, _, _, _| Err(UNUSED.into()),
    },
    rootfs: vm_manager::RootfsFlavor::Office,
    live_pages: false,
    mid_session_model_switch: false,
    runtimes: Runtimes::Fixed(RuntimeMode::Vm),
    profiles: &[],
    logins: &[],
    vm_ceiling: |_| Err(UNUSED.into()),
    net_policy: |_| Err(UNUSED.into()),
    vm_prompt: |_, _| Err(UNUSED.into()),
};

/// A workspace product, as exarch-gui is.
pub(crate) const WORKSPACE: Product = Product {
    name: "Exarch",
    app: exarch::app::EXARCH,
    house: House {
        admit: exarch::vm::Folder::admit,
        ..OFFICE.house
    },
    rootfs: vm_manager::RootfsFlavor::Dev,
    runtimes: Runtimes::Offered {
        default: RuntimeMode::Host,
    },
    ..OFFICE
};

const UNUSED: &str = "a fixture product builds no session";

/// Canonical target avoids symlink ambiguity and overlap with the guest's granted /tmp.
pub(crate) fn workshop(tag: &str) -> tempfile::TempDir {
    // CARGO_TARGET_TMPDIR is only set for integration tests.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/synod-test");
    std::fs::create_dir_all(&root).expect("test workshop root");
    let root = std::fs::canonicalize(root).expect("canonical test workshop root");
    tempfile::Builder::new()
        .prefix(&format!("synod-{tag}-"))
        .tempdir_in(root)
        .expect("temp workshop")
}
