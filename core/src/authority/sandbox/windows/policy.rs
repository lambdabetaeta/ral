//! The list of paths that `CreateProcessSecurityEnvironment` takes, a
//! `FlatBuffer` `PSEC`; layout after microsoft/mxc's
//! `ProcessSecurityEnvironment.fbs` (MIT).
//!
//! Windows obeys the longest listed path that covers a file, so each path the
//! grant names is listed as what ral's rules give at it.

use crate::authority::policy::FsOp;
use crate::fact::PlaceFailure;
use crate::path::RealPath;
use std::collections::BTreeMap;

/// What the list says of a path and of all beneath it, down to a longer path
/// that it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Denied,
    /// Names may be listed, contents not read.
    Listed,
    Readable,
    Writable,
}

pub(super) struct Policy {
    /// Keyed by the `\\?\` spelling: one word per spelling.
    paths: BTreeMap<String, Access>,
    online: bool,
    /// Whether the clipboard cannot be read.
    pub(super) clipboard_shut: bool,
}

impl Policy {
    /// `denied` holds every place where something denied lies, with the least
    /// op taken away there. `listed` is a folder whose names alone may be seen,
    /// where nothing else is given.
    pub(super) fn new(
        read: &[RealPath],
        write: &[RealPath],
        denied: &[(FsOp, RealPath)],
        listed: Option<&RealPath>,
        online: bool,
    ) -> Result<Self, PlaceFailure> {
        let allowed = |places: &[RealPath], at: &RealPath| places.iter().any(|p| p.contains(at));
        let taken = |op: FsOp, at: &RealPath| {
            (denied.iter()).any(|(from, place)| *from <= op && place.contains_folded(at))
        };
        let given = |at: &RealPath| {
            let written = allowed(write, at);
            if written && !taken(FsOp::Write, at) {
                Access::Writable
            } else if (written || allowed(read, at)) && !taken(FsOp::Read, at) {
                Access::Readable
            } else {
                // Also a write denial spelled in a case that no allowance has
                // (a name absent at the grant): less than ral gives, never more.
                Access::Denied
            }
        };
        let named = (read.iter().chain(write))
            .chain(denied.iter().map(|(_, at)| at))
            .map(|at| (at, given(at)));
        let listed = listed.map(|at| match given(at) {
            Access::Denied if !taken(FsOp::Read, at) => (at, Access::Listed),
            access => (at, access),
        });
        // `listed` comes last, so its word stands.
        let paths = (named.chain(listed))
            .map(|(at, access)| Ok((verbatim(at)?, access)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            paths,
            online,
            clipboard_shut: false,
        })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let listed = |access| {
            let paths = self.paths.iter().filter(|&(_, &a)| a == access);
            Field::Strings(paths.map(|(path, _)| path.as_str()).collect())
        };
        let online = |field| if self.online { field } else { Field::Absent };
        // Default action allow; absent is deny.
        let egress = Field::Table(vec![online(Field::Inline(&[1]))]);
        let root = [
            Field::Inline(&[1, 0, 1, 0]), // version 1.1
            online(Field::String("internetClient,privateNetworkClientServer")),
            Field::Absent, // disallow_win32k_system_calls
            Field::Inline(&[2 * u8::from(self.clipboard_shut), 0, 0, 0, 0, 0, 0, 0]), // ui_restrictions
            listed(Access::Writable),
            listed(Access::Readable),
            listed(Access::Denied),
            Field::Table(vec![Field::Absent, egress]), // network_policy: no proxy
            listed(Access::Listed),
        ];
        let mut buffer = Buffer(b"\0\0\0\0PSEC".to_vec());
        buffer.table(0, &root);
        buffer.align(8); // as a builder leaves it; one kind of verifier insists
        buffer.0
    }
}

/// Without `\\?\`, Windows silently drops a path of over 260 characters.
fn verbatim(at: &RealPath) -> Result<String, PlaceFailure> {
    let path = at.as_path();
    let text = crate::path::utf8(path)
        .map_err(|_| PlaceFailure::NotUnicode(crate::text::quote_native(path.as_os_str())))?;
    let bare = text.strip_prefix(r"\\?\").unwrap_or(text);
    Ok(format!(r"\\?\{bare}"))
}

enum Field<'a> {
    Absent,
    /// A scalar or struct, aligned to its own size.
    Inline(&'a [u8]),
    String(&'a str),
    /// Absent when empty.
    Strings(Vec<&'a str>),
    Table(Vec<Self>),
}

impl Field<'_> {
    /// The bytes it takes within its table.
    fn size(&self) -> usize {
        match self {
            Self::Absent => 0,
            Self::Inline(bytes) => bytes.len(),
            Self::Strings(texts) if texts.is_empty() => 0,
            Self::String(_) | Self::Strings(_) | Self::Table(_) => 4,
        }
    }
}

/// Written front to back: each object fills the offset slot that points at it.
struct Buffer(Vec<u8>);

impl Buffer {
    fn align(&mut self, to: usize) {
        self.0.resize(self.0.len().next_multiple_of(to), 0);
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn push(&mut self, number: usize) {
        self.0.extend_from_slice(&le32(number));
    }

    /// Point `slot` at the end of the buffer, where its object now begins.
    fn land(&mut self, slot: usize) {
        self.put(slot, &le32(self.0.len() - slot));
    }

    /// A vtable, its table, then what the table's fields point at.
    fn table(&mut self, slot: usize, fields: &[Field<'_>]) {
        let mut end = 4usize; // past the offset to the vtable
        // Where each field lies within the table; 0 for an absent one.
        let places: Vec<usize> = (fields.iter())
            .map(|field| match field.size() {
                0 => 0,
                size => {
                    let place = end.next_multiple_of(size);
                    end = place + size;
                    place
                }
            })
            .collect();
        self.align(2);
        let vtable = self.0.len();
        for entry in [4 + 2 * fields.len(), end].iter().chain(&places) {
            self.0.extend_from_slice(&le32(*entry)[..2]);
        }
        self.align(8);
        self.land(slot);
        let table = self.0.len();
        self.push(table - vtable);
        self.0.resize(table + end, 0);
        for (field, &place) in fields.iter().zip(&places) {
            let at = table + place;
            match field {
                Field::Inline(bytes) => self.put(at, bytes),
                Field::String(text) => self.string(at, text),
                Field::Strings(texts) if place != 0 => self.strings(at, texts),
                Field::Table(fields) => self.table(at, fields),
                Field::Absent | Field::Strings(_) => {}
            }
        }
    }

    fn string(&mut self, slot: usize, text: &str) {
        self.align(4);
        self.land(slot);
        self.push(text.len());
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
    }

    fn strings(&mut self, slot: usize, texts: &[&str]) {
        self.align(4);
        self.land(slot);
        self.push(texts.len());
        let first = self.0.len();
        self.0.resize(first + 4 * texts.len(), 0);
        for (index, text) in texts.iter().enumerate() {
            self.string(first + 4 * index, text);
        }
    }
}

fn le32(number: usize) -> [u8; 4] {
    u32::try_from(number)
        .expect("a policy is far smaller than 4 GiB")
        .to_le_bytes()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
