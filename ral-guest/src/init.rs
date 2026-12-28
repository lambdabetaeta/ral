//! PID 1 supervises engines, reaps orphans, and serves `ports::MOUNTS` and `ports::INIT`.

mod engine_table;
mod halt;
mod mounts;
mod requests;
mod serve;

pub(crate) use serve::serve;
