#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

#[cfg(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
))]
fn main() {
    exarch::main(&synod::PRODUCT.house);
    #[expect(
        clippy::disallowed_methods,
        clippy::disallowed_macros,
        reason = "Tauri's codegen: its expansion exits the process, and prints, when building the context panics; `site!` wraps calls, not a macro invocation"
    )]
    let context = tauri::generate_context!();
    desktop::run(&synod::PRODUCT, context);
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
)))]
fn main() -> std::process::ExitCode {
    exarch::main(&synod::PRODUCT.house);
    desktop::run_unavailable(&synod::PRODUCT)
}
