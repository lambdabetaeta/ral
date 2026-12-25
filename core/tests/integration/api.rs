//! What the engine hands a host: values, IR, schemes, observations, session state.

mod argv;
mod deep_terms;
mod detach;
mod gitdir;
#[cfg(unix)]
mod grants;
mod ill_typed;
mod modules;
mod observations;
mod paths;
mod session;
mod syntax;
mod transport;
mod typecheck;
mod words;
