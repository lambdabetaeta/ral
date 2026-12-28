# Poison is ignored unless the lock restates the outside

**Every lock is taken through `crate::sync`, which ignores poison, except a lock whose guarded state restates something outside the process, which keeps poison through `LockExt::lock_strict` and says in its doc what tears.**

## Why

Ignoring poison is sound where every mutation under the lock is total: the panic was unrelated, and propagating it would disable the lock for every later run. A lock restating the outside (a frame on a socket, a file's length) can be left disagreeing with it by a panic between the outside change and its restatement; resuming over that is worse than refusing, so `lock_strict` returns `PoisonedLock`.

## Where

- `clippy.toml` bans `Mutex::lock`, `RwLock::{read, write}` and `Condvar::wait*`; the replacements are `LockExt`, `RwLockExt` and `CondvarExt` in `core/src/sync.rs`, minted at `Silent::{IgnorePoison, KeepPoison}` (`core/src/sync/site.rs`).
- `lock_strict` users: `core/src/protocol/channel.rs`, `netgate/src/ledger.rs`, `exarch/src/bus/run.rs` ([[one-lock-surrounds-the-run|the run lock]]).
- Pinned by `strict_keeps_the_poison_that_the_other_policy_recovers` (`core/src/sync.rs`). Whether a given lock restates the outside is a review rule.

## See also

[[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]], [[decisions/261022_own-files|own-files]]
