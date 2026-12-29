use crate::desktop_app::DesktopApp;
use exarch::product::EXARCH_PRODUCT;

/// A workspace product, as exarch-gui is.
pub(crate) const WORKSPACE: DesktopApp = DesktopApp {
    product: EXARCH_PRODUCT,
    tagline: "",
    live_pages: false,
    mid_session_model_switch: false,
    profiles: &[],
    logins: &[],
};

/// Canonical target avoids symlink ambiguity.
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

/// Two pictures that differ.
pub(crate) fn pictures() -> [exarch::record::Picture; 2] {
    [32, 64].map(|height| {
        let picture =
            serde_json::json!({"format": "png", "width": 32, "height": height, "data": "AA=="});
        serde_json::from_value(picture).expect("a picture")
    })
}
