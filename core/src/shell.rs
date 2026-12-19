//! The shell: runtime values and state, evaluation, execution, and session entry points.

pub mod boot;
pub mod builtins;
pub(crate) mod concurrency;
pub mod evaluator;
pub(crate) mod exec;
pub mod grant;
pub mod load;
pub mod run;
pub mod runtime;
