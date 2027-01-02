//! A coding agent based on the ral shell, driven in process under a
//! user-chosen grant policy.
//!
//! The whole agent is here: the CLI, capability composition, the
//! [`agent::Agent`] exchange driver, the [`provider::Provider`] transport, and
//! the two frontends ([`tui::run`] / [`headless::Headless::run`]).  The `exarch` binary is
//! a thin shell over [`run`]; integration tests link this library directly.
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_macros,
        reason = "[test] libtest captures print macros"
    )
)]
#![cfg_attr(
    all(test, target_os = "macos"),
    allow(
        linker_messages,
        reason = "Apple's linker warns that so large a test binary may unwind slowly"
    )
)]
pub mod account_store;
pub(crate) mod agent;
pub(crate) mod agent_directory;
pub mod app;
pub(crate) mod board;
pub(crate) mod boot;
pub mod card;
mod child_stderr;
pub(crate) mod cli;
pub mod clock;
pub(crate) mod config;
mod crash;
pub(crate) mod enquiry;
pub(crate) mod exarchate;
pub mod exarchates;
pub mod failure;
mod file_lock;
#[cfg(feature = "vm")]
pub mod folders;
pub(crate) mod headless;
#[cfg(not(any(test, feature = "test-util")))]
pub(crate) mod host;
#[cfg(any(test, feature = "test-util"))]
pub mod host;
pub(crate) mod latch;
mod launch;
mod launcher;
pub(crate) mod library;
pub(crate) mod mcp;
pub mod net_policy;
pub(crate) mod picture;
pub(crate) mod place;
pub mod policy;
pub mod product;
pub mod prompt;
pub mod provider;
pub mod record;
pub(crate) mod redirect;
pub(crate) mod schedule;
pub(crate) mod shell_eval;
pub(crate) mod signals;
mod site;
pub(crate) mod skill;
#[cfg(all(unix, any(test, feature = "test-util")))]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[doc(hidden)]
pub mod test_helper;
pub(crate) mod tui;
#[cfg(all(feature = "vm", not(any(test, feature = "test-util"))))]
pub(crate) mod vm;
#[cfg(all(feature = "vm", any(test, feature = "test-util")))]
pub mod vm;
pub mod window;

use clap::CommandFactory;
use product::Product;
use ral_core::own::OwnDir;
use std::path::Path;

/// Engine definitions for local and `--engine` sessions.
pub static ENGINE_DEFINITIONS: [ral_core::engine::EngineDefinition; 1] =
    [ral_core::engine::EngineDefinition {
        tag: shell_eval::builtins::ENGINE_TAG,
        runtime: boot::engine_runtime,
        boot: boot::boot_engine,
        named_profile: policy::named_profile,
    }];

/// The full pre-`main` dispatch for a `main`: core's
/// [`serve_process`](ral_core::invocation::serve_process) over exarch's
/// [`ENGINE_DEFINITIONS`], and the exit its answer calls for
/// ([`exit_if_served`](ral_core::invocation::exit_if_served)).
///
/// Returns only when this process is no re-exec child, so a `main` calls it as
/// its first real statement.  A `#[ctor]` calls
/// [`exit_if_re_exec_child_before_main`] instead, which serves child roles
/// without doing shell startup recovery for the test harness.
pub fn exit_if_re_exec_child() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process(&ENGINE_DEFINITIONS));
}

/// [`exit_if_re_exec_child`] for a `#[ctor]`: core's
/// [`serve_process_before_main`](ral_core::invocation::serve_process_before_main)
/// over the same [`ENGINE_DEFINITIONS`], and the same exit.
///
/// The pipeline anchor re-execs the running binary, which under `cargo test` is
/// the libtest harness, so its flag must be served before libtest sees argv and
/// rejects it.  A constructor runs before `main`, where std has argv on some
/// platforms and not others, hence the separate form; it is the body of every
/// [`pre_main_ctor!`] and not otherwise called.
#[doc(hidden)]
pub fn exit_if_re_exec_child_before_main() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process_before_main(
        &ENGINE_DEFINITIONS,
    ));
}

/// Emit the `#[ctor]` running [`exit_if_re_exec_child_before_main`].
///
/// A re-exec child is then gone before libtest sees flags it would reject.
/// Once per binary; gate with `#[cfg(test)]` where only the test build wants it.
#[macro_export]
macro_rules! pre_main_ctor {
    () => {
        #[ctor::ctor(unsafe)]
        fn init_pre_main() {
            $crate::exit_if_re_exec_child_before_main();
        }
    };
}

#[cfg(test)]
pre_main_ctor!();

/// Metadata shown in the startup banner.
pub struct SessionInfo<'a> {
    pub system_size: usize,
    pub system_files: &'a [std::path::PathBuf],
    pub sandbox: &'a policy::Sandbox,
    /// What the config files grant.
    pub config: &'a [policy::CapabilityFile],
    /// Whose project it is.
    pub folder: &'a Path,
    /// The place where the agent's shell runs, if not here.
    pub at: Option<&'a str>,
    /// The line that says that the project's config file has another text than was approved.
    pub differs: Option<String>,
}

/// Dispatch a re-executed role or serve `product` under [`SERVE`].
/// Returns only when the app should open a window.
pub fn main(product: &'static Product) {
    exit_if_re_exec_child();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == SERVE)
    {
        ral_core::invocation::exit_if_served(Some(run(product)));
    }
    provider::move_credentials();
}

/// The first flag passed by the starting window.
const SERVE: &str = "--serve";

/// Run the command line for `product`. Returns the exit code, any failure already reported.
pub fn run(product: &'static Product) -> u8 {
    let matches = cli::Cli::command().get_matches();
    let c = cli::Cli::of(&matches).unwrap_or_else(|why| why.exit());
    // A served exarchate's starter names the program when it prints the failure.
    let served = c.serve;
    provider::move_credentials();
    let done = launch::dispatch(product, &matches, c);
    if let Err(why) = &done {
        // A host failure already opens with the name.
        let why = why.strip_prefix("exarch: ").unwrap_or(why);
        let name = if served { "" } else { "exarch: " };
        ral_core::errln!("{name}{why}");
    }
    done.is_err().into()
}

/// The name of the folder `dir`, which is the exarchate's own.
fn name_of(dir: &OwnDir) -> String {
    ral_core::path::file_name(dir.path()).map_or_default(ral_core::path::shown)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use ral_core::own::OwnDir;
    use std::path::Path;
    use std::time::{Duration, Instant};

    pub(crate) fn with_xdg_home(test: &str, body: impl FnOnce(&Path)) {
        const CHILD: &str = "EXARCH_XDG_TEST_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            let home = Path::new(&home);
            body(home);
            std::fs::write(home.join("finished"), b"").unwrap();
            return;
        }
        let home = OwnDir::for_test("xdg-home").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, home.path())
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .current_dir(home.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{test}: {status}");
                assert!(
                    home.try_stat("finished").unwrap().is_some(),
                    "{test} did not run"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let killed = child.kill();
        let exited = child.wait();
        panic!("{test} exceeded its deadline; kill: {killed:?}; exit: {exited:?}");
    }
}
