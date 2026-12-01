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
    exarch::exit_if_re_exec_child();
    #[expect(
        clippy::disallowed_methods,
        clippy::disallowed_macros,
        reason = "Tauri's codegen: its expansion exits the process, and prints, when building the context panics; `site!` wraps calls, not a macro invocation"
    )]
    let context = tauri::generate_context!();
    desktop::run(exarch_gui::product(), context);
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
)))]
fn main() -> std::process::ExitCode {
    desktop::run_unavailable(exarch_gui::product())
}
