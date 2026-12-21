use crate::product::{Product, RuntimeMode, Runtimes, TerritoryPolicy};

/// An office product, as Synod is: stat-only accounts and no capability profiles.
pub(crate) const OFFICE: Product = Product {
    name: "Synod",
    tagline: "",
    app: exarch::app::SYNOD,
    config_file: "providers.ral",
    config_label: "provider settings",
    territory: TerritoryPolicy::StrictOffice,
    rootfs: vm_manager::RootfsFlavor::Office,
    live_pages: false,
    diff_review: false,
    mid_session_model_switch: false,
    runtimes: Runtimes::Fixed(RuntimeMode::Vm),
    profiles: &[],
    logins: &[],
    vm_ceiling: |_| Err(UNUSED.into()),
    net_policy: |_| Err(UNUSED.into()),
    vm_prompt: |_, _| Err(UNUSED.into()),
    host_workspace: |_, _, _| Err(UNUSED.into()),
    host_prompt: |_, _, _, _| Err(UNUSED.into()),
};

/// A workspace product, as exarch-gui is: work-tree walks and diff review.
pub(crate) const WORKSPACE: Product = Product {
    name: "Exarch",
    app: exarch::app::EXARCH,
    territory: TerritoryPolicy::Workspace,
    rootfs: vm_manager::RootfsFlavor::Dev,
    diff_review: true,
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

/// A gated root over the identity engine.
pub(crate) fn scripted_host(
    run_dir: &ral_core::own::OwnDir,
    script: exarch::provider::scripted::Script,
) -> exarch::host::Host {
    use exarch::app::{RunLock, SYNOD, Scratch};
    use exarch::host::{LaunchConfig, LaunchEngine};
    use exarch::provider::Provider;
    use std::sync::Arc;

    let config = LaunchConfig::for_test(run_dir);
    let lock = RunLock::try_acquire(run_dir).expect("run lock");
    let scratch = Arc::new(Scratch::found(SYNOD, run_dir, lock).expect("bound engine scratch"));
    let engine = LaunchEngine::Identity {
        scratch,
        cwd: ral_core::host::cwd().expect("test cwd"),
        grants: ral_core::authority::policy::GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    };
    let provider = Arc::new(Provider::scripted("test-model", script));
    let (host, staged) = exarch::host::Host::start(
        config,
        "system".into(),
        engine,
        provider,
        ral_core::protocol::RecordedGrants::default(),
        None,
    )
    .expect("host launches its root");
    assert!(
        staged.is_empty(),
        "desktop gates only interactive submissions"
    );
    host
}
