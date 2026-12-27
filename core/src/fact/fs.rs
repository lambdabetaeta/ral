//! Filesystem query records and their pure construction from observed metadata.

use crate::data::Finite;
use crate::data::datum::{Datum, UnsignedInt};
use crate::path::{Kind, Stat};
use crate::ty::Typed;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the epoch, or 0 when the field is unrecorded or pre-epoch.
fn secs_since_epoch(t: Option<SystemTime>) -> Finite {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default()
        .into()
}

/// An entry returned by `list-dir`.
#[derive(Datum, Typed)]
pub(crate) struct DirEntry {
    name: String,
    #[datum("type")]
    kind: Kind,
    size: UnsignedInt<u64>,
    mtime: Finite,
}

impl DirEntry {
    pub(crate) fn of(name: String, stat: &Stat) -> Self {
        let Stat {
            kind, len, mtime, ..
        } = *stat;
        Self {
            name,
            kind,
            size: UnsignedInt(len),
            mtime: secs_since_epoch(mtime),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

/// Metadata returned by `file-info`.
#[derive(Datum, Typed)]
pub(crate) struct FileInfo {
    name: String,
    #[datum("type")]
    kind: Kind,
    size: UnsignedInt<u64>,
    mtime: Finite,
    atime: Finite,
    btime: Finite,
    readonly: bool,
    target: Option<String>,
}

impl FileInfo {
    pub(crate) fn of(name: String, stat: &Stat, target: Option<String>) -> Self {
        Self {
            name,
            kind: stat.kind,
            size: UnsignedInt(stat.len),
            mtime: secs_since_epoch(stat.mtime),
            atime: secs_since_epoch(stat.atime),
            btime: secs_since_epoch(stat.btime),
            readonly: stat.readonly,
            target,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_size_clamps_only_at_the_written_int_boundary() {
        let stat = Stat {
            kind: Kind::File,
            socket: false,
            len: u64::MAX,
            readonly: false,
            mtime: None,
            atime: None,
            btime: None,
            #[cfg(unix)]
            mode: 0,
            #[cfg(windows)]
            reparse_tag: None,
            #[cfg(windows)]
            hidden: false,
        };
        let record = FileInfo::of("file".into(), &stat, None).encode();
        assert_eq!(record.field("size"), Some(&i64::MAX.encode()));
    }
}
