#![allow(
    clippy::disallowed_methods,
    reason = "a build script reads cargo's environment"
)]

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let linux_gui = target_os == "linux"
        && target_env != "musl"
        && std::env::var_os("CARGO_FEATURE_LINUX_GUI").is_some();
    if matches!(target_os.as_str(), "macos" | "windows") || linux_gui {
        tauri_build::build();
    }
}
