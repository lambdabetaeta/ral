// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// A port of `filesystem_dacl.rs` from Microsoft's mxc at 0e7c3dd — the
// `DaclManager` apply/restore engine — respelled for ral's error types and
// `windows-sys` bindings, then rekeyed onto path-derived capability SIDs, so
// crash recovery only reclaims profiles. Ported units keep upstream's names
// so each diffs against the one it was taken from.

use super::acl::Target;
use super::ledger::ledger_dir;
use super::mutex::PathMutexGuard;
use super::{DaclError, GrantKind, cancelled};
use crate::data::json::{self, JsonDecode, JsonEncode, JsonFormat, JsonRef};
use crate::fact::{DecodeFailure, JsonEncodeFailure};
use crate::own::OwnError;
use crate::path::Visibility;
use crate::process::cancel::Scope;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The stamp store: the completion witness for [`super::ensure_frozen_grant`],
/// one [`Stamp`] entry per propagation that ran to the end. No upstream
/// counterpart — mxc restores its stamps, so completion never needs
/// witnessing across sessions.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StampStore {
    #[serde(default)]
    stamps: BTreeSet<String>,
}

impl JsonDecode for StampStore {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        json::decode_structural(value)
    }
}
impl JsonEncode for StampStore {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        Ok(json::serialize_structural(self, format))
    }
}

/// A witness namespace: keys are a per-variant tag and the unfolded canonical
/// spelling, as in [`super::fs_capability_name`], so no two objects or
/// mutations share a witness. The path mutex folds instead: a lock errs the
/// other way.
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

/// The stamp store's file name within [`ledger_dir`] — named once so the
/// orphan sweep can recognize and skip it by identity rather than by a second
/// spelling that could drift from this one.
pub(super) const STAMP_STORE_FILE_NAME: &str = "stamps.json";

/// Under `target`'s path mutex: skip iff the store and `is_present` both
/// witness `stamp`; else clear, apply, record. Clearing first stops a crash
/// mid-apply on a recreated root from leaving an old witness beside a stamped
/// root. `cancel` is polled before blocking on the mutex and after.
pub(super) fn ensure_stamped(
    target: Target<'_>,
    stamp: Stamp,
    cancel: &Scope,
    is_present: impl FnOnce(Target<'_>) -> bool,
    apply: impl FnOnce(Target<'_>) -> Result<(), DaclError>,
) -> Result<(), DaclError> {
    let key = stamp.key(target.name);
    cancelled(cancel)?;
    let _guard = PathMutexGuard::acquire(target.path)?;
    cancelled(cancel)?;
    if stamp_recorded(&key) && is_present(target) {
        return Ok(());
    }
    clear_stamp(&key)?;
    apply(target)?;
    record_stamp(&key)
}

/// Missing, unreadable or corrupt reads as "not recorded": the cost of a false
/// no is one redundant — idempotent — propagation, whose record then rewrites
/// the store whole.
fn stamp_recorded(key: &str) -> bool {
    ledger_dir()
        .ok()
        .and_then(|dir| {
            dir.load_json::<StampStore>(STAMP_STORE_FILE_NAME)
                .ok()
                .flatten()
        })
        .is_some_and(|s| s.stamps.contains(key))
}

fn record_stamp(key: &str) -> Result<(), DaclError> {
    set_stamp(key, true)
}

fn clear_stamp(key: &str) -> Result<(), DaclError> {
    set_stamp(key, false)
}

/// Read-merge-write under the store's own path mutex, so two sessions
/// recording different stamps never drop each other's. A corrupt store reads
/// as empty and is rewritten — entries lost that way cost redundant restamps,
/// never authority.
fn set_stamp(key: &str, present: bool) -> Result<(), DaclError> {
    let dir = ledger_dir()?;
    let _guard = PathMutexGuard::acquire(&dir.path().join(STAMP_STORE_FILE_NAME))?;
    let mut store: StampStore = match dir.load_json(STAMP_STORE_FILE_NAME) {
        Ok(found) => found.unwrap_or_default(),
        Err(OwnError::Json { .. }) => StampStore::default(),
        Err(e) => return Err(e.into()),
    };
    let changed = if present {
        store.stamps.insert(key.to_string())
    } else {
        store.stamps.remove(key)
    };
    if !changed {
        return Ok(());
    }
    Ok(dir.store_json(STAMP_STORE_FILE_NAME, &store, Visibility::Public)?)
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
