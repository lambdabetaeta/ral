//! Filesystem query records and their pure construction from observed metadata.

use crate::data::datum::UnsignedInt;
use crate::path::EntryName;
use crate::path::shown;
use crate::path::{Kind, Stat};
use crate::record;
use std::ffi::OsStr;
use std::time::SystemTime;

/// Seconds since the epoch, or 0 when the field is unrecorded or pre-epoch.
fn secs_since_epoch(t: Option<SystemTime>) -> i64 {
    t.map_or(0, super::unix_secs)
}

/// An entry returned by `list-dir`.
pub(crate) struct DirEntry {
    name: String,
    kind: Kind,
    size: UnsignedInt<u64>,
    mtime: i64,
}

record!(typed DirEntry {
    name: "name",
    kind: "type",
    size: "size",
    mtime: "mtime",
});

impl DirEntry {
    pub(crate) fn of(name: &EntryName, stat: &Stat) -> Self {
        let Stat {
            kind, len, mtime, ..
        } = *stat;
        Self {
            name: shown(name.as_os_str()),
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
pub(crate) struct FileInfo {
    name: String,
    kind: Kind,
    size: UnsignedInt<u64>,
    mtime: i64,
    atime: i64,
    btime: i64,
    readonly: bool,
    target: Option<String>,
}

record!(typed FileInfo {
    name: "name",
    kind: "type",
    size: "size",
    mtime: "mtime",
    atime: "atime",
    btime: "btime",
    readonly: "readonly",
    target: "target",
});

impl FileInfo {
    pub(crate) fn of(name: &OsStr, stat: &Stat, target: Option<String>) -> Self {
        Self {
            name: shown(name),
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
    use crate::data::datum::Datum as _;

    #[test]
    fn file_size_clamps_only_at_the_written_int_boundary() {
        let stat = Stat {
            kind: Kind::File,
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
        let record = FileInfo::of(OsStr::new("file"), &stat, None).encode();
        assert_eq!(record.field("size"), Some(&i64::MAX.encode()));
    }
}
