//! External commands, pipelines, output capture, and redirection.

pub(crate) mod capture;
pub(crate) mod command;
pub(crate) mod pipeline;
mod record;
pub(crate) mod redirect;
pub(crate) mod resolve;

#[cfg(seccomp)]
pub(in crate::shell) use command::apt;
#[cfg(unix)]
pub(in crate::shell) use command::detach;
