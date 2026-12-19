//! Windows `AppContainer` confinement. Profiles isolate named objects by
//! filesystem projection; each launch receives its own capability set.

pub(crate) mod appcontainer;
pub(crate) mod dacl;
mod local;
pub(crate) mod session;
