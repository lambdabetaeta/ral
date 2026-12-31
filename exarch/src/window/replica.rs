//! The file in which a window keeps the log that it was sent, from the log's first byte on. It
//! may go at any time: an exarchate agrees to all of it before it is read.

use super::messages::{Past, measured};
use super::next_line;
use crate::app::parse_dir_name;
use crate::file_lock::FileLock;
use ral_core::own::{Entry, OwnDir};
use std::fs::File;
use std::io::{self, BufReader, Seek as _, Write as _};
use std::time::Duration;

const SUFFIX: &str = ".jsonl";
/// How long a replica that is not written stays.
const UNUSED: Duration = Duration::from_hours(30 * 24);

pub(crate) struct Replica {
    file: BufReader<File>,
    /// So that it has one writer.
    _lock: FileLock,
    /// The bytes that it had when it was opened, or 0 once it was emptied.
    had: u64,
}

impl Replica {
    /// `name`'s in `folder`, unless another window holds it, and what the hello says of it.
    pub(super) fn open(folder: &OwnDir, name: &str) -> io::Result<(Self, Past)> {
        let name = format!("{name}{SUFFIX}");
        drop(folder.append(&name)?);
        let mut file = folder.open_update(&name)?;
        let lock = FileLock::attempt(file.try_clone()?)?;
        let (bytes, sum) = measured(&file)?;
        file.rewind()?;
        sweep(folder);
        let replica = Self {
            file: BufReader::new(file),
            _lock: lock,
            had: bytes,
        };
        Ok((replica, Past::Prefix { bytes, sum }))
    }

    /// Itself if the exarchate `agreed`, and else emptied.
    pub(super) fn greeted(mut self, agreed: bool) -> Option<Self> {
        (agreed || self.empty().is_ok()).then_some(self)
    }

    /// The next line that it had, unless the window has `folded` them all. If it fails, it is
    /// empty.
    pub(super) fn next(&mut self, folded: u64) -> Option<io::Result<Vec<u8>>> {
        (folded < self.had).then(|| {
            next_line(&mut self.file)
                .and_then(|line| line.ok_or_else(|| io::ErrorKind::UnexpectedEof.into()))
                .map_err(|why| {
                    let _ = self.empty();
                    let said = format!("this window's copy of the log could not be read: {why}");
                    io::Error::other(said)
                })
        })
    }

    /// Append `line`. If it fails, it is empty.
    pub(super) fn append(&mut self, line: &[u8]) -> io::Result<()> {
        (self.file.get_mut().write_all(line)).inspect_err(|_| drop(self.empty()))
    }

    fn empty(&mut self) -> io::Result<()> {
        self.had = 0;
        self.file.get_ref().set_len(0)
    }
}

/// Remove each replica in `folder` that no window holds and that is [`UNUSED`].
fn sweep(folder: &OwnDir) {
    for Entry { name, stat, .. } in folder.list().into_iter().flatten() {
        let exarchate = name.strip_suffix(SUFFIX).and_then(parse_dir_name);
        let age = stat.mtime.and_then(|at| at.elapsed().ok());
        if exarchate.is_some()
            && age.is_some_and(|age| age > UNUSED)
            && let Ok(file) = folder.open_update(&name)
            && let Ok(_lock) = FileLock::attempt(file)
        {
            let _ = folder.remove(&name);
        }
    }
}
