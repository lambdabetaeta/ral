#![allow(
    clippy::disallowed_methods,
    reason = "a build script reads cargo's environment"
)]

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let is_macos_or_windows = target_os == "macos" || target_os == "windows";
    let is_linux_gui = std::env::var("CARGO_FEATURE_LINUX_GUI").is_ok();
    let env_musl = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("musl");

    if is_macos_or_windows || (target_os == "linux" && !env_musl && is_linux_gui) {
        tauri_build::build();
    }
}
