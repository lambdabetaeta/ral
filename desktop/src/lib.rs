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
pub mod product;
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

pub use product::{
    Product, ProfileDescriptor, ProfileId, RuntimeMode, Shared, StartOptions, TerritoryPolicy,
};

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
    ral_core::errln!(
        "{}: desktop window is disabled; rebuild with `--features linux-gui` on Linux.",
        product.slug
    );
    std::process::ExitCode::FAILURE
}
