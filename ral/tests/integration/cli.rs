//! What the `ral` process does: argv, stdin and tty, rc and login, plugins, the REPL, signals, `ral-sh`.

mod audit;
mod check;
mod diagnostics;
mod examples;
mod invocation;
mod login;
mod non_text;
pub(crate) mod pipeline;
mod pipeline_windows;
mod plugins;
mod posix_bridge;
mod prompt;
mod repl;
mod signals;
mod variables;
mod workers;
