//! Shared desktop application shell over `exarch` for `synod` and `exarch-gui`.

#![cfg_attr(
    not(any(
        target_os = "macos",
        windows,
        all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
    )),
    allow(
        dead_code,
        unused_imports,
        clippy::unused_self,
        reason = "only GUI builds call the window layer; default headless Linux checks the shared core"
    )
)]

mod assistant;
mod folder;
mod product;
mod seam;
mod site;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod test_fixture;
#[cfg(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
))]
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri command handlers receive deserialized arguments and injected state by value"
)]
mod window;
mod wire;

pub use assistant::ground::House;
pub use exarch::vm::Shared;
pub use folder::grant::admit_documents;
pub use product::{Product, RuntimeMode, Runtimes, StartOptions};

#[cfg(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
))]
pub fn run(product: &'static Product, context: tauri::Context<tauri::Wry>) {
    window::app::run(product, context);
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
)))]
pub fn run_unavailable(product: &'static Product) -> std::process::ExitCode {
    let remedy = if cfg!(all(target_os = "linux", not(target_env = "musl"))) {
        "rebuild with `--features linux-gui`"
    } else if cfg!(target_os = "linux") {
        "the window needs glibc, so build for a glibc target with `--features linux-gui`"
    } else {
        "the window runs only on macOS, Windows and glibc Linux"
    };
    ral_core::errln!(
        "{}: this build has no desktop window; {remedy}.",
        product.name
    );
    std::process::ExitCode::FAILURE
}
