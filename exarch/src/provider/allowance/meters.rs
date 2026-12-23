//! Per-vendor readers behind [`super::read`], whose `match` is the only place
//! anything above this module switches on a vendor.

pub(super) mod codex;
pub(super) mod openrouter;
