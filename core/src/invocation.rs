//! Shared process-role dispatch for `ral`, `exarch` and test constructors.
//!
//! A warrant must enter confinement before opening or pinning anything.

use crate::fact::OWN_FAILURE;
use crate::site::{Silent, site};
use crate::{Invocation, Role, authority, classify, io::terminal, uutils};
use std::ffi::OsString;

/// The engine of a front end in this process tree, or of a guest's host.
#[cfg(unix)]
fn run_engine(definitions: &'static [crate::engine::EngineDefinition]) -> ! {
    let patience = std::time::Duration::from_secs(30);
    crate::carrier::run_engine(
        definitions,
        &authority::policy::GrantStack::default(),
        patience,
    )
}

/// Serve `role`, returning its exit code or leaving normal startup to the caller.
#[cfg_attr(
    not(unix),
    allow(unused_variables, reason = "only a Unix engine reads its definitions")
)]
pub fn serve(
    role: &Invocation<'_>,
    definitions: &'static [crate::engine::EngineDefinition],
) -> Option<u8> {
    match *role {
        #[cfg(unix)]
        Invocation::EnvReport => Some(crate::host::login_env::serve_report()),
        #[cfg(unix)]
        Invocation::Warrant(args) => Some(authority::sandbox::serve_warrant(args)),
        Invocation::PipelineAnchor => Some(crate::shell::exec::pipeline::anchor::serve()),
        #[cfg(unix)]
        Invocation::Engine => {
            authority::sandbox::boot();
            run_engine(definitions)
        }
        #[cfg(seccomp)]
        Invocation::GuestEngine(args) => {
            authority::sandbox::boot();
            if let Err(error) = crate::process::domain::install(args) {
                terminal::cmd_error("ral", &error);
                return Some(OWN_FAILURE.get());
            }
            run_engine(definitions)
        }
        Invocation::BundledTool(args) => {
            authority::sandbox::pin();
            Some(serve_bundled_tool(args))
        }
        Invocation::Shell => {
            authority::sandbox::boot();
            None
        }
    }
}

/// Exit after [`serve`] finishes a role; continue normal startup otherwise.
/// Role handlers must finish cleanup before returning an exit code.
pub fn exit_if_served(code: Option<u8>) {
    if let Some(code) = code {
        site!(Silent::ServedRoleExit, std::process::exit(i32::from(code)));
    }
}

/// Serve this process's role from `main`, using std's argv without requiring `/proc`.
pub fn serve_process(definitions: &'static [crate::engine::EngineDefinition]) -> Option<u8> {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    serve(&classify(&argv), definitions)
}

/// Serve a test re-exec before libtest can reject its role flag.
/// An ordinary test harness pins the launchers without doing shell startup recovery.
///
/// Without glibc on Linux, std's argv is still empty here. [`argv_before_main`]
/// supplies the role, but cannot initialise std's argv for uucore; bundled-tool
/// tests are therefore ignored under `cfg(ctor_without_argv)`.
pub fn serve_process_before_main(
    definitions: &'static [crate::engine::EngineDefinition],
) -> Option<u8> {
    let args = argv_before_main();
    let invocation = classify(&args);
    if !matches!(invocation, Invocation::Shell) {
        return serve(&invocation, definitions);
    }
    #[cfg(any(test, feature = "test-util"))]
    if let Some(code) = crate::test_helper::confinement::probe::serve() {
        return Some(code);
    }
    authority::sandbox::pin();
    None
}

/// Read argv without `argv[0]` before std captures it on non-glibc Linux.
/// Musl passes no argv to `.init_array` constructors. Failure is fatal.
#[cfg(ctor_without_argv)]
fn argv_before_main() -> Vec<OsString> {
    use std::os::unix::ffi::OsStringExt;
    let cmdline = site!(Silent::ArgvBeforeMain, std::fs::read("/proc/self/cmdline"))
        .unwrap_or_else(|e| {
            panic!(
                "a pre-main constructor on a non-glibc Linux has no argv but /proc/self/cmdline, \
                 and it could not be read: {e}"
            )
        });
    // Each argument ends in a NUL, so the last piece of a plain split is empty.
    let args = cmdline.strip_suffix(&[0]).unwrap_or(&cmdline);
    args.split(|&b| b == 0)
        .skip(1)
        .map(|arg| OsString::from_vec(arg.to_vec()))
        .collect()
}

/// Read argv without `argv[0]` where std makes it available before `main`.
#[cfg(not(ctor_without_argv))]
fn argv_before_main() -> Vec<OsString> {
    std::env::args_os().skip(1).collect()
}

/// `ral --ral-bundled-tool <tool> <args...>` runs under the parent's confinement.
fn serve_bundled_tool(args: &[OsString]) -> u8 {
    let Some((tool, args)) = args.split_first() else {
        terminal::cmd_error(
            "ral",
            &format!("{} requires a tool name", Role::BundledTool.flag()),
        );
        return OWN_FAILURE.get();
    };
    uutils::serve(tool, args.iter().cloned())
}
