//! Embeddable ral shell. Hosts use [`shell::boot`] to load a prelude baked
//! at build time and start a [`Shell`].
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_macros,
        reason = "[test] libtest captures print macros"
    )
)]

// A derived instance names this crate as its users do.
extern crate self as ral_core;

pub mod authority;
pub mod builtin;
pub mod carrier;
pub mod compile;
pub mod data;
pub mod diagnostic;
pub mod egress;
pub mod elaborator;
pub mod engine;
pub mod environ;
pub mod error;
pub mod external_editor;
pub mod fact;
pub mod host;
pub mod invocation;
pub mod io;
pub mod ir;
pub mod marshal;
pub mod own;
pub mod path;
/// The documented names of `prelude.ral`, harvested by `build.rs`.
pub(crate) mod prelude_manifest {
    include!(concat!(env!("OUT_DIR"), "/prelude_manifest.rs"));
}
pub mod process;
pub mod protocol;
mod role;
pub mod shell;
mod site;
pub mod source;
pub mod sync;
pub mod syntax;
#[cfg(feature = "test-util")]
pub mod test_access;
#[cfg(any(test, feature = "test-util"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub mod test_helper;
pub mod text;
pub mod ty;
pub mod typecheck;
pub mod uutils;

pub use io::{Captured, Retained, RunIo, RunStdin, Streams};
pub use process::RequestedTerminalAccess;
pub use role::{Invocation, Role, classify};
pub use shell::boot::HostSurface;
pub use shell::concurrency::{Handle, HandleInner};
pub use shell::grant::SpawnGrant;
pub use shell::runtime::{
    Break, DefaultPolicy, Error, Escape, EventSink, HookName, HookRegistrationFailure,
    HookSignature, ListRef, MapRef, Runtime, Settled, Shell, SurfaceSink, Value, View,
};
pub use ty::Scheme;
pub use typecheck::{SessionSchemes, TypeError, bake_prelude, typecheck};

/// Handle role flags in re-executed unit-test binaries before libtest parses argv.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn init_lib_test_binary() {
    invocation::exit_if_served(invocation::serve_process_before_main(&[]));
}
