// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Adapted from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

use super::acl::Target;
use super::mutex::PathMutexGuard;
use super::{DaclError, GrantKind, cancelled};
use crate::own::{OwnDir, OwnError};
use crate::path::{Visibility, XdgKind};
use crate::process::cancel::Scope;
use std::collections::BTreeSet;

/// Record completed propagations for [`super::ensure_frozen_grant`].
type StampStore = BTreeSet<String>;

/// Key completion by operation tag and unfolded canonical path, consistent
/// with [`super::fs_capability_name`].
#[derive(Clone, Copy)]
pub(super) enum Stamp {
    Grant(GrantKind),
    Label,
}

impl Stamp {
    fn tag(self) -> &'static str {
        match self {
            Self::Grant(kind) => kind.tag(),
            Self::Label => "label",
        }
    }

    fn key(self, name: &str) -> String {
        format!("{}|{name}", self.tag())
    }
}

const STAMP_STORE_FILE_NAME: &str = "stamps.json";

/// Keep the store under XDG state; tests can relocate it with `XDG_STATE_HOME`.
fn store_dir() -> Result<OwnDir, DaclError> {
    Ok(OwnDir::xdg("ral", XdgKind::State)?.make_dir("sandbox-dacl")?)
}

/// Under `target`'s path mutex: skip iff the store and `is_present` both
/// witness `stamp`; else clear, apply, record. Clearing first stops a crash
/// mid-apply on a recreated root from leaving an old witness beside a stamped
/// root. `cancel` is polled while the mutex is waited for, and after.
pub(super) fn ensure_stamped(
    target: Target<'_>,
    stamp: Stamp,
    cancel: &Scope,
    is_present: impl FnOnce(Target<'_>) -> bool,
    apply: impl FnOnce(Target<'_>) -> Result<(), DaclError>,
) -> Result<(), DaclError> {
    let key = stamp.key(target.name);
    cancelled(cancel)?;
    let _guard = PathMutexGuard::acquire(target.path, cancel)?;
    cancelled(cancel)?;
    if stamp_recorded(&key) && is_present(target) {
        return Ok(());
    }
    clear_stamp(&key)?;
    apply(target)?;
    record_stamp(&key)
}

/// A missing, unreadable or corrupt store supplies no witness. Propagation
/// may repeat and rewrite the store.
fn stamp_recorded(key: &str) -> bool {
    store_dir()
        .ok()
        .and_then(|dir| dir.load::<StampStore>(STAMP_STORE_FILE_NAME).ok().flatten())
        .is_some_and(|stamps| stamps.contains(key))
}

fn record_stamp(key: &str) -> Result<(), DaclError> {
    set_stamp(key, true)
}

fn clear_stamp(key: &str) -> Result<(), DaclError> {
    set_stamp(key, false)
}

/// Serialize read-merge-write on the store path. A corrupt store is treated
/// as empty; missing witnesses require restamping.
fn set_stamp(key: &str, present: bool) -> Result<(), DaclError> {
    let dir = store_dir()?;
    // Whoever holds it does so for one write.
    let unstoppable = crate::process::SessionScope::default().child();
    let _guard = PathMutexGuard::acquire(&dir.path().join(STAMP_STORE_FILE_NAME), &unstoppable)?;
    let mut store: StampStore = match dir.load(STAMP_STORE_FILE_NAME) {
        Ok(found) => found.unwrap_or_default(),
        Err(OwnError::Json { .. }) => BTreeSet::new(),
        Err(e) => return Err(e.into()),
    };
    let changed = if present {
        store.insert(key.to_string())
    } else {
        store.remove(key)
    };
    if !changed {
        return Ok(());
    }
    Ok(dir.store(STAMP_STORE_FILE_NAME, &store, Visibility::Public)?)
}

#[cfg(test)]
pub(super) fn recorded(stamp: Stamp, name: &str) -> bool {
    stamp_recorded(&stamp.key(name))
}

#[cfg(test)]
pub(super) fn record(stamp: Stamp, name: &str) -> Result<(), DaclError> {
    record_stamp(&stamp.key(name))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
