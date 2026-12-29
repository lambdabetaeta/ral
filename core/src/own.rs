//! Files accessed with the user's own authority, outside shell grants and
//! audit cards.
//!
//! [`OwnDir`] operations use entry names relative to held handles and do not
//! follow links below the root. [`UserFile`] resolves a path from
//! the program's layout; it and reads of user-supplied paths follow links.
//! Writes to user-supplied paths require exclusive creation.

use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::data::json::{self, JsonFormat};
use crate::fact::{IoCause, IoContext, IoLeaf, JsonInputFailure, OwnAct, OwnJsonCause, OwnLeaf};

use self::site::Silent;
use crate::authority::policy::Ungoverned;
use crate::environ::EnvVars;
use crate::host;
use crate::path::{
    Access, Dir, EntryName, Handle, Kind, LeafMode, LexicalPath, Located, Reading, RealPath,
    Resolver, Stat, Visibility, Writing, XdgKind, app_dir, dangling, extension, file_name, shown,
    spelled_parent, sync_dir, sync_dir_chain, unsynced, walk, walk_dir, walk_dir_made,
    walk_dir_made_synced,
};
use crate::site::site;
use crate::sync::LockExt as _;

mod site;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

/// How many times a name is made over, where another process makes it first.
const MAKE_TRIES: usize = 3;

/// Cache XDG roots by their configured path spelling.
static ROOTS: Mutex<BTreeMap<PathBuf, OwnDir>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
thread_local! {
    static BEFORE_WITHIN_DESCENT: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// The `staged` and `renamed` hooks of [`on_publish`].
#[cfg(any(test, feature = "test-util"))]
type PublishHooks = (fn(), fn());

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static ON_PUBLISH: std::cell::Cell<Option<PublishHooks>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with this thread's [`OwnDir::publish`] calling `staged` once the
/// file is synced, and `renamed` once it is installed, before the directory
/// sync.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn on_publish<T>(staged: fn(), renamed: fn(), f: impl FnOnce() -> T) -> T {
    struct Restore(Option<PublishHooks>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ON_PUBLISH.set(self.0);
        }
    }
    let _restore = Restore(ON_PUBLISH.replace(Some((staged, renamed))));
    f()
}

// ── The minting points ────────────────────────────────────────────────

/// `l`, vouched for as the user's own, for reading.
fn reading(l: Located) -> Located<Reading> {
    site!(Silent::Read, Ungoverned::read(l))
}

/// `h`, vouched for as the user's own, for writing.
fn writing<H: Handle>(h: H) -> H::As<Writing> {
    site!(Silent::Write, Ungoverned::write(h))
}

// ── Errors ────────────────────────────────────────────────────────────

/// Why an operation failed, naming its native spelling and what to do.
#[derive(Debug)]
pub enum OwnError {
    /// No base for `kind`: no absolute `XDG_<KIND>_HOME`, no home bound, and
    /// none in the user database.
    NoXdgBaseDir(XdgKind),
    /// A relative name, in a process with no cwd to read it against.
    NoCwd(PathBuf),
    /// A link where the program keeps a file of its own.
    Linked(PathBuf),
    /// `at`, a file the user writes or names or a base of the program's
    /// layout, is a link to `to`, which is not there.
    Dangling { at: PathBuf, to: PathBuf },
    /// `at` is not beneath `root`.
    Outside { at: PathBuf, root: PathBuf },
    /// The OS refused `act` at `at`; `to` is where a link at `at` led.
    Io {
        act: OwnAct,
        at: PathBuf,
        to: Option<PathBuf>,
        error: io::Error,
    },
    /// The JSON at `at` is not the value `act` was to read.
    Json {
        act: OwnAct,
        at: PathBuf,
        cause: OwnJsonCause,
    },
}

impl OwnError {
    /// The OS's kind; `NotFound` for a base, a cwd or a target there is none
    /// of; `InvalidInput` for a link or a place outside; `InvalidData` for
    /// JSON that is not the value's.
    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::NoXdgBaseDir(_) | Self::NoCwd(_) | Self::Dangling { .. } => {
                io::ErrorKind::NotFound
            }
            Self::Linked(_) | Self::Outside { .. } => io::ErrorKind::InvalidInput,
            Self::Io { error, .. } => error.kind(),
            Self::Json { .. } => io::ErrorKind::InvalidData,
        }
    }

    /// Whether nothing was at the place: the OS said `NotFound`.
    fn is_absent(&self) -> bool {
        matches!(self, Self::Io { error, .. } if error.kind() == io::ErrorKind::NotFound)
    }
}

impl fmt::Display for OwnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                act: OwnAct::Make,
                at,
                error,
                ..
            } if error.kind() == io::ErrorKind::AlreadyExists => write!(
                f,
                "{} already exists, and is never overwritten: choose another name",
                crate::text::quote_native(at.as_os_str())
            ),
            Self::Io {
                act: OwnAct::Write,
                at,
                to: Some(to),
                error,
            } if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
            {
                write!(
                    f,
                    "could not write {}: it is a link to {}, which cannot be changed ({error}); \
                     change it where it is generated (home-manager, for one), or replace the \
                     link with a file",
                    crate::text::quote_native(at.as_os_str()),
                    crate::text::quote_native(to.as_os_str())
                )
            }
            Self::Io { act, at, error, .. } => {
                write!(
                    f,
                    "could not {} {}: {error}",
                    <&str>::from(*act),
                    crate::text::quote_native(at.as_os_str())
                )
            }
            _ => f.write_str(&IoCause::from(self).to_string()),
        }
    }
}

impl std::error::Error for OwnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            Self::Json { .. }
            | Self::NoXdgBaseDir(_)
            | Self::NoCwd(_)
            | Self::Linked(_)
            | Self::Dangling { .. }
            | Self::Outside { .. } => None,
        }
    }
}

impl From<OwnError> for io::Error {
    /// The kind kept, the portable [`IoCause`] the payload.
    fn from(e: OwnError) -> Self {
        Self::new(e.kind(), IoCause::from(&e))
    }
}

impl From<&OwnError> for IoCause {
    fn from(error: &OwnError) -> Self {
        let leaf = match error {
            OwnError::NoXdgBaseDir(kind) => OwnLeaf::NoXdgBaseDir(*kind),
            OwnError::NoCwd(path) => OwnLeaf::NoCwd(crate::text::quote_native(path.as_os_str())),
            OwnError::Linked(path) => OwnLeaf::Linked(crate::text::quote_native(path.as_os_str())),
            OwnError::Dangling { at, to } => OwnLeaf::Dangling {
                at: crate::text::quote_native(at.as_os_str()),
                to: crate::text::quote_native(to.as_os_str()),
            },
            OwnError::Outside { at, root } => OwnLeaf::Outside {
                at: crate::text::quote_native(at.as_os_str()),
                root: crate::text::quote_native(root.as_os_str()),
            },
            OwnError::Io { act, at, to, error } => {
                return crate::io::failure(error).at(IoContext::Owned {
                    act: *act,
                    at: crate::text::quote_native(at.as_os_str()),
                    to: to
                        .as_ref()
                        .map(|to| crate::text::quote_native(to.as_os_str())),
                });
            }
            OwnError::Json { act, at, cause } => OwnLeaf::Json {
                act: *act,
                at: crate::text::quote_native(at.as_os_str()),
                cause: cause.clone(),
            },
        };
        Self::new(IoLeaf::Owned(leaf))
    }
}

impl From<OwnError> for String {
    fn from(error: OwnError) -> Self {
        error.to_string()
    }
}

/// The OS's refusal of `act` at `at`.
fn io_at(act: OwnAct, at: &Path, error: io::Error) -> OwnError {
    OwnError::Io {
        act,
        at: at.to_path_buf(),
        to: None,
        error,
    }
}

/// A walk's refusal `error` of `act` at `at`, said as what to do: a failed
/// directory sync is [`OwnAct::Sync`] at the directory it failed at, and a link
/// at `at` that leads nowhere is [`OwnError::Dangling`].
fn walked(act: OwnAct, at: &Path, error: io::Error) -> OwnError {
    let error = match unsynced(error) {
        Ok((synced, error)) => return io_at(OwnAct::Sync, synced.as_path(), error),
        Err(error) => error,
    };
    if let Some(to) = dangling(&error) {
        return OwnError::Dangling {
            at: at.to_path_buf(),
            to: to.to_path_buf(),
        };
    }
    io_at(act, at, error)
}

/// [`OwnError::Dangling`] where `found`, the walk of `at`, ended absent past a
/// link: the link's target is not there.
fn dangled(at: &Path, found: &Located) -> Option<OwnError> {
    let to = found
        .linked_to()
        .filter(|_| found.trace().kind().is_none())?;
    Some(OwnError::Dangling {
        at: at.to_path_buf(),
        to: to.to_path_buf(),
    })
}

// ── Roots and spellings ───────────────────────────────────────────────

/// `path` as a spelling to walk: an absolute one as it stands, a relative one
/// read against the process's cwd.
fn anchored(path: &Path) -> Result<LexicalPath, OwnError> {
    if let Some(absolute) = LexicalPath::absolute(path) {
        return Ok(absolute);
    }
    let cwd = host::cwd().ok_or_else(|| OwnError::NoCwd(path.to_path_buf()))?;
    Ok(Resolver::at(&EnvVars::new(), &cwd).anchor(path))
}

/// The directory `spelling` names, held, each absent name of it made
/// owner-only first; `at` is how errors name it.
fn made(spelling: &LexicalPath, at: &Path) -> Result<Dir<Writing>, OwnError> {
    walk_dir_made(spelling)
        .map(writing)
        .map_err(|e| walked(OwnAct::Make, at, e))
}

/// Resolve a fresh directory handle and an absolute spelling for `path`.
fn root(path: &Path) -> Result<OwnDir, OwnError> {
    let spelling = anchored(path)?;
    let dir = made(&spelling, path)?;
    Ok(OwnDir::new(dir, spelling))
}

// ── OwnDir ────────────────────────────────────────────────────────────

/// A directory the program keeps for itself, held.
///
/// Entry operations are handle-relative and do not follow links. `Clone`
/// shares the handle; display uses the stored path.
#[derive(Clone)]
pub struct OwnDir(Arc<OwnDirInner>);

/// The handle of an [`OwnDir`] and the spelling it was reached by.
struct OwnDirInner {
    dir: Dir<Writing>,
    path: LexicalPath,
}

/// One entry of a listing, with what a stat of it found, not followed.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub stat: Stat,
}

impl Entry {
    /// Whether this is what a write that was killed before it could publish has left.
    #[must_use]
    pub fn is_unpublished(&self) -> bool {
        self.stat.kind == Kind::File && self.name.starts_with(EntryName::STAGED)
    }
}

impl OwnDir {
    fn new(dir: Dir<Writing>, path: LexicalPath) -> Self {
        Self(Arc::new(OwnDirInner { dir, path }))
    }

    /// Hold [`app_dir`] under the host's `kind` base. Follow links on the way
    /// to it and create absent components owner-only. Reuse the cached handle
    /// for the same app directory spelling.
    ///
    /// # Errors
    /// [`OwnError::NoXdgBaseDir`] where the host names no `kind` base and the user
    /// database no home; [`OwnError::Dangling`] where a link on the way leads
    /// nowhere; the walk's, or a make's.
    pub fn xdg(app: &'static str, kind: XdgKind) -> Result<Self, OwnError> {
        Self::xdg_with(app, kind, false)
    }

    /// [`Self::xdg`], syncing created entries and writable held directories up to
    /// the first nonwritable ancestor. A nonwritable cached leaf is skipped, but
    /// its parent is still examined. Directory syncing is a no-op on Windows.
    ///
    /// # Errors
    /// The walk's, a make's, an effective-access probe's, or a required directory sync's.
    pub fn xdg_synced(app: &'static str, kind: XdgKind) -> Result<Self, OwnError> {
        Self::xdg_with(app, kind, true)
    }

    /// Resolve the XDG directory afresh, creating absent components. Does not
    /// consult or fill the cache, so a disposable root may be recreated.
    ///
    /// # Errors
    /// An unavailable XDG base, or the walk's or make's error.
    pub fn xdg_fresh(app: &'static str, kind: XdgKind) -> Result<Self, OwnError> {
        let path = app_dir(kind, app).ok_or(OwnError::NoXdgBaseDir(kind))?;
        root(&path)
    }

    /// Resolve the existing XDG directory afresh, following links as in [`Self::xdg`].
    /// Does not consult or fill the cache, create any entries, or sync.
    ///
    /// # Errors
    /// An unavailable XDG base or the walk's error. Only absence is `Ok(None)`.
    pub fn xdg_existing(app: &'static str, kind: XdgKind) -> Result<Option<Self>, OwnError> {
        let path = app_dir(kind, app).ok_or(OwnError::NoXdgBaseDir(kind))?;
        let spelling = anchored(&path)?;
        match walk_dir(&spelling).map_err(|error| walked(OwnAct::Open, &path, error)) {
            Ok(dir) => Ok(Some(Self::new(writing(dir), spelling))),
            Err(error) if error.is_absent() => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn xdg_with(app: &'static str, kind: XdgKind, synced: bool) -> Result<Self, OwnError> {
        let path = app_dir(kind, app).ok_or(OwnError::NoXdgBaseDir(kind))?;
        let known = ROOTS.lock_ignore_poison().get(&path).cloned();
        let resolved = if let Some(resolved) = known {
            resolved
        } else {
            // Walk outside the cache lock, then retain the actual winner.
            let resolved = if synced {
                let spelling = anchored(&path)?;
                let dir = walk_dir_made_synced(&spelling)
                    .map(writing)
                    .map_err(|error| walked(OwnAct::Make, &path, error))?;
                Self::new(dir, spelling)
            } else {
                root(&path)?
            };
            ROOTS
                .lock_ignore_poison()
                .entry(path)
                .or_insert(resolved)
                .clone()
        };
        if synced {
            sync_dir_chain(&resolved.0.dir)
                .map_err(|error| walked(OwnAct::Sync, resolved.path(), error))?;
        }
        Ok(resolved)
    }

    /// Persist entries in this held directory. On Windows this is a no-op
    /// and does not order namespace changes across power loss.
    ///
    /// # Errors
    /// [`OwnError::Io`] with [`OwnAct::Sync`] at the held directory's position.
    pub fn sync(&self) -> Result<(), OwnError> {
        sync_dir(&self.0.dir).map_err(|error| io_at(OwnAct::Sync, self.position().as_path(), error))
    }

    /// The spelling walked to obtain this handle. A consumer of that name
    /// resolves it again and may reach a different object.
    pub fn path(&self) -> &Path {
        self.0.path.as_path()
    }

    /// The resolved position when this handle was obtained, not a fresh lookup.
    pub fn position(&self) -> &RealPath {
        self.0.dir.real()
    }

    /// Whether both handles hold the same directory, independently of spelling.
    pub fn same_directory(&self, other: &Self) -> bool {
        self.0.dir.trace().last_id() == other.0.dir.trace().last_id()
    }

    /// Walk `path` with links followed and relative to the process cwd if
    /// needed. Compare the resolved position, then descend from this handle
    /// by entry names. This directory counts as beneath itself.
    ///
    /// # Errors
    /// [`OwnError::Outside`] where it lands elsewhere; [`OwnError::NoCwd`];
    /// the walk's; and [`dir`](Self::dir)'s for each name down.
    pub fn within(&self, path: &Path) -> Result<Self, OwnError> {
        let outside = || OwnError::Outside {
            at: path.to_path_buf(),
            root: self.path().to_path_buf(),
        };
        let at = walk_dir(&anchored(path)?).map_err(|e| walked(OwnAct::Open, path, e))?;
        let names = at.real().relative_to(self.position()).ok_or_else(outside)?;
        #[cfg(test)]
        BEFORE_WITHIN_DESCENT.with(|hook| {
            if let Some(hook) = hook.take() {
                hook();
            }
        });
        let reached = names
            .iter()
            .try_fold(self.clone(), |dir, name| dir.descend(name))?;
        if reached.0.dir.trace().last_id() != at.trace().last_id() {
            return Err(io_at(
                OwnAct::Open,
                path,
                io::Error::other(crate::fact::PathIoLeaf::DirectoryChanged),
            ));
        }
        Ok(reached)
    }

    /// The directory `name`.
    ///
    /// # Errors
    /// `NotFound`; [`OwnError::Linked`]; `NotADirectory`.
    pub fn dir(&self, name: &str) -> Result<Self, OwnError> {
        self.descend(&self.entry(OwnAct::Open, name)?)
    }

    /// The directory `name`, made owner-only where absent.
    ///
    /// # Errors
    /// [`OwnError::Linked`]; `NotADirectory`; the make's.
    pub fn make_dir(&self, name: &str) -> Result<Self, OwnError> {
        self.make_entry(&self.entry(OwnAct::Make, name)?, Visibility::Private)
    }

    /// The directory `name`, which this user alone may enter, made so where absent.
    ///
    /// # Errors
    /// [`Self::make_dir`]'s; `PermissionDenied` where others may enter it.
    pub fn secret_dir(&self, name: &str) -> Result<Self, OwnError> {
        let name = self.entry(OwnAct::Make, name)?;
        let dir = self.make_entry(&name, Visibility::Secret)?;
        (dir.0.dir.validate_private()).map_err(|e| self.failed(OwnAct::Open, &name, e))?;
        Ok(dir)
    }

    /// The user's own directory `name`, which nobody else may enter. Unlike [`Self::dir`], this
    /// keeps nobody from removing it meanwhile, on Windows either.
    ///
    /// # Errors
    /// `NotADirectory`; `PermissionDenied` where others may enter it.
    pub fn private_dir(&self, name: &str) -> io::Result<Self> {
        let name = self.entry(OwnAct::Open, name)?;
        let found = self.find(OwnAct::Open, &name)?;
        let dir = (found.into_dir()).map_err(|_| io::ErrorKind::NotADirectory)?;
        dir.validate_private()?;
        Ok(Self::new(dir, self.0.path.join(&name)))
    }

    /// Create the directory `name` exclusively with private visibility. Does not sync.
    ///
    /// # Errors
    /// `AlreadyExists` if anything is at `name`; the make's or the open's.
    pub fn create_dir(&self, name: &str) -> Result<Self, OwnError> {
        self.create_entry(&self.entry(OwnAct::Make, name)?, Visibility::Private)
    }

    /// List entries in name order, skipping non-Unicode names and vanished entries.
    ///
    /// # Errors
    /// The listing's, or the stat of an entry that is there and cannot be
    /// stated.
    pub fn list(&self) -> Result<Vec<Entry>, OwnError> {
        let listing = (self.0.dir.read_dir()).map_err(|e| io_at(OwnAct::List, self.path(), e))?;
        let mut entries = Vec::new();
        for listed in listing {
            let Some(name) = site!(Silent::ListEntryName, listed.name().as_os_str() => to_str())
            else {
                continue;
            };
            match listed.stat() {
                Ok(seen) => entries.push(Entry {
                    name: name.to_owned(),
                    stat: seen.stat.clone(),
                }),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    let error = io::Error::new(e.kind(), crate::io::failure(e));
                    return Err(io_at(OwnAct::List, &self.at(listed.name()), error));
                }
            }
        }
        Ok(entries)
    }

    /// The Unicode names here, in order. Unlike [`Self::list`], this asks nothing of the
    /// entries, one of which may be a mount that does not answer.
    ///
    /// # Errors
    /// The listing's.
    pub fn names(&self) -> Result<Vec<String>, OwnError> {
        let names = (self.0.dir.names()).map_err(|e| io_at(OwnAct::List, self.path(), e))?;
        let text = |name: &EntryName| {
            site!(Silent::ListEntryName, name.as_os_str() => to_str()).map(str::to_owned)
        };
        Ok(names.iter().filter_map(text).collect())
    }

    /// What is at `name`, not followed; `None` where nothing is, or nothing
    /// can be said.
    pub fn stat(&self, name: &str) -> Option<Stat> {
        self.try_stat(name).ok().flatten()
    }

    /// What is at `name`, not followed; `Ok(None)` only for an absent entry.
    ///
    /// # Errors
    /// An invalid entry name or the lookup's error.
    pub fn try_stat(&self, name: &str) -> Result<Option<Stat>, OwnError> {
        let name = self.entry(OwnAct::Open, name)?;
        Ok(self.find(OwnAct::Open, &name)?.stat().cloned())
    }

    /// Install `bytes` at a vacant `name`, returning the staged read-write handle
    /// positioned after the bytes. Sync the file before renaming, then sync this
    /// directory. Windows does not certify namespace changes across power loss.
    ///
    /// # Errors
    /// `AlreadyExists` for a taken name, including a link; the stage's, write's,
    /// rename's or sync's. A directory sync failure leaves the file installed.
    pub fn publish(
        &self,
        name: &str,
        bytes: &[u8],
        visibility: Visibility,
    ) -> Result<File, OwnError> {
        let file = self.install(name, bytes, visibility)?;
        self.sync()?;
        Ok(file)
    }

    /// [`Self::publish`] before it syncs this directory: on an error nothing is installed.
    fn install(&self, name: &str, bytes: &[u8], visibility: Visibility) -> Result<File, OwnError> {
        let name = self.entry(OwnAct::Make, name)?;
        let mut staged = self
            .find(OwnAct::Make, &name)?
            .stage_vacant(visibility)
            .map_err(|error| self.failed(OwnAct::Make, &name, error))?;
        let failed = |error| self.failed(OwnAct::Write, &name, error);
        staged.file().write_all(bytes).map_err(failed)?;
        staged.sync().map_err(failed)?;
        #[cfg(any(test, feature = "test-util"))]
        let (on_staged, on_renamed) = ON_PUBLISH.get().unzip();
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = on_staged {
            hook();
        }
        let file = staged.install_vacant().map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                self.failed(OwnAct::Make, &name, error)
            } else {
                failed(error)
            }
        })?;
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = on_renamed {
            hook();
        }
        Ok(file)
    }

    /// Install `bytes` as [`Self::publish`] does at `name`, or where that is taken at the
    /// first vacant of `stem 2.ext`, `stem 3.ext`, and so on. Returns the name it took too.
    /// The caller syncs this directory.
    ///
    /// # Errors
    /// The stage's, write's or rename's: nothing is installed.
    pub fn publish_beside(
        &self,
        name: &str,
        bytes: &[u8],
        visibility: Visibility,
    ) -> Result<(String, File), OwnError> {
        let (stem, dotted) =
            extension(name).map_or((name, ""), |ext| name.split_at(name.len() - ext.len() - 1));
        let mut candidate = name.to_owned();
        let mut number = 2_u32;
        loop {
            match self.install(&candidate, bytes, visibility) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                installed => return installed.map(|file| (candidate, file)),
            }
            candidate = format!("{stem} {number}{dotted}");
            number += 1;
        }
    }

    /// Read JSON from `name`. Return `Ok(None)` for an absent entry; invalid
    /// JSON is an error.
    ///
    /// # Errors
    /// [`OwnError::Linked`] for a link; the read's; [`OwnError::Json`] for
    /// text that is not the value, with its syntax or decode cause.
    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, OwnError> {
        let bytes = match self.read(name) {
            Ok(bytes) => bytes,
            Err(error) if error.is_absent() => return Ok(None),
            Err(error) => return Err(error),
        };
        json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| OwnError::Json {
                act: OwnAct::Read,
                at: self.path().join(name),
                cause: match error {
                    JsonInputFailure::Syntax(cause) => OwnJsonCause::Syntax(cause),
                    JsonInputFailure::Decode(cause) => OwnJsonCause::Decode(cause),
                },
            })
    }

    /// [`Self::replace`] `name` with `value` as JSON, encoded first.
    ///
    /// # Errors
    /// [`OwnError::Linked`] for a link; the write's.
    ///
    /// # Panics
    /// As [`json::serialize_structural`] does.
    pub fn store<T: Serialize + ?Sized>(
        &self,
        name: &str,
        value: &T,
        visibility: Visibility,
    ) -> Result<(), OwnError> {
        let bytes = json::serialize_structural(value, JsonFormat::Pretty);
        self.replace(name, &bytes, visibility)
    }

    /// Replace `name` with `bytes`, whole: staged beside it, synced, renamed
    /// over it, so a reader sees the old file or the new.  The directory is then
    /// synced, best effort: a crash may bring the old file back.  `Public` keeps
    /// a present file's mode; `Secret` is owner-only whatever was there.
    ///
    /// # Errors
    /// [`OwnError::Linked`] for a link; the write's.
    pub fn replace(
        &self,
        name: &str,
        bytes: &[u8],
        visibility: Visibility,
    ) -> Result<(), OwnError> {
        let name = self.entry(OwnAct::Write, name)?;
        let failed = |error| self.failed(OwnAct::Write, &name, error);
        let mut staged = self
            .unlinked(OwnAct::Write, &name)?
            .stage(visibility)
            .map_err(failed)?;
        staged.file().write_all(bytes).map_err(failed)?;
        staged.publish().map_err(failed)
    }

    /// The bytes of `name`.
    ///
    /// # Errors
    /// `NotFound`; [`OwnError::Linked`]; the read's.
    pub fn read(&self, name: &str) -> Result<Vec<u8>, OwnError> {
        let name = self.entry(OwnAct::Read, name)?;
        let mut bytes = Vec::new();
        (self.opened(OwnAct::Read, &name)?)
            .read_to_end(&mut bytes)
            .map_err(|e| self.failed(OwnAct::Read, &name, e))?;
        Ok(bytes)
    }

    /// Open an existing file for reading.
    ///
    /// # Errors
    /// `NotFound`; [`OwnError::Linked`]; the open's.
    pub fn open(&self, name: &str) -> Result<File, OwnError> {
        self.opened(OwnAct::Open, &self.entry(OwnAct::Open, name)?)
    }

    /// An existing regular file for reading, writing in place and syncing.
    /// Never creates, truncates, appends or follows a link.
    ///
    /// # Errors
    /// `NotFound`; [`OwnError::Linked`]; `InvalidInput` for a nonregular file;
    /// the open's, including missing read/write permission.
    pub fn open_update(&self, name: &str) -> Result<File, OwnError> {
        let name = self.entry(OwnAct::Open, name)?;
        self.unlinked(OwnAct::Open, &name)?
            .open_data(Access::Update, Visibility::Public)
            .map_err(|error| self.failed(OwnAct::Open, &name, error))
    }

    /// `name` for appending, made owner-only where absent: each write lands whole
    /// at the end, whoever else appends.
    ///
    /// # Errors
    /// [`OwnError::Linked`]; the open's.
    pub fn append(&self, name: &str) -> Result<File, OwnError> {
        self.open_made(name, Access::Append, Visibility::Secret)
    }

    /// Open `name` for writing in place, creating it if absent without truncating.
    ///
    /// # Errors
    /// [`OwnError::Linked`]; the open's.
    pub fn open_write(&self, name: &str) -> Result<File, OwnError> {
        self.open_made(name, Access::Write, Visibility::Public)
    }

    /// A file made now for writing under an invented name: `prefix`, sixteen
    /// random alphanumerics, `suffix`.  The name and the handle.
    ///
    /// # Errors
    /// The make's; `InvalidInput` for a `prefix` or `suffix` that is no part
    /// of an entry name.
    pub fn create_fresh(
        &self,
        prefix: &str,
        suffix: &str,
        visibility: Visibility,
    ) -> Result<(String, File), OwnError> {
        let text = EntryName::fresh_text(prefix, suffix);
        let name = EntryName::parse(OsStr::new(&text))
            .map_err(|e| io_at(OwnAct::Make, &self.path().join(prefix), e.into()))?;
        let file = writing(self.0.dir.absent(name.clone()))
            .open_data(Access::Write, visibility)
            .map_err(|e| self.failed(OwnAct::Make, &name, e))?;
        Ok((text, file))
    }

    /// Rename `from` to `to` in this directory, over whatever `to` is.
    ///
    /// # Errors
    /// `NotFound` where `from` is not there; the rename's.
    pub fn rename(&self, from: &str, to: &str) -> Result<(), OwnError> {
        let (from, to) = (
            self.entry(OwnAct::Rename, from)?,
            self.entry(OwnAct::Rename, to)?,
        );
        (self.find(OwnAct::Rename, &from)?)
            .rename(&to)
            .map_err(|e| self.failed(OwnAct::Rename, &from, e))
    }

    /// Rename `from` to a vacant `to` in this held directory.
    /// Does not follow links or sync. On Windows no handle may deny delete sharing.
    ///
    /// # Errors
    /// `NotFound` for a missing source, `AlreadyExists` for a taken
    /// destination; the lookup's or the rename's.
    pub fn rename_vacant(&self, from: &str, to: &str) -> Result<(), OwnError> {
        let from = self.entry(OwnAct::Rename, from)?;
        let to = self.entry(OwnAct::Rename, to)?;
        (self.find(OwnAct::Rename, &from)?)
            .rename_vacant(&to)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    self.failed(OwnAct::Make, &to, error)
                } else {
                    self.failed(OwnAct::Rename, &from, error)
                }
            })
    }

    /// Move `name` into the directory `to`, over what is there. Does not sync.
    ///
    /// # Errors
    /// `NotFound` for a missing source; the rename's.
    pub fn move_into(&self, name: &str, to: &Self) -> Result<(), OwnError> {
        let [from, to] = [self, to].map(|dir| dir.position().as_path().join(name));
        site!(Silent::Write, std::fs::rename(&from, to))
            .map_err(|error| io_at(OwnAct::Rename, &from, error))
    }

    /// Remove `name`, whatever it is: a directory with everything beneath it,
    /// a link as the link.  Nothing is followed; nothing there is no error.
    ///
    /// # Errors
    /// The removal's, at the real path of the entry it failed at.
    pub fn remove(&self, name: &str) -> Result<(), OwnError> {
        self.remove_entry(&self.entry(OwnAct::Remove, name)?)
    }

    /// Remove the directory `name` if nothing is in it.
    ///
    /// # Errors
    /// `NotFound`; `DirectoryNotEmpty`; the removal's.
    pub fn remove_empty(&self, name: &str) -> Result<(), OwnError> {
        let name = self.entry(OwnAct::Remove, name)?;
        (self.find(OwnAct::Remove, &name)?.remove())
            .map_err(|e| self.failed(OwnAct::Remove, &name, e))
    }

    /// Hold the host temp directory itself. Absent path components are
    /// created owner-only; this call creates no test subdirectory.
    ///
    /// # Errors
    /// The temp directory's.
    #[cfg(any(test, feature = "test-util"))]
    pub fn temp_for_test() -> Result<Self, OwnError> {
        root(&host::temp_dir())
    }

    /// Hold the directory at `path`, which a walk has resolved.
    ///
    /// # Errors
    /// The walk's.
    pub fn at_real(path: &RealPath) -> Result<Self, OwnError> {
        root(path.as_path())
    }

    /// A fresh directory of its own in the temp directory, for a test double
    /// that makes something in it; removed when the guard is dropped.
    ///
    /// # Errors
    /// The temp directory's, or the make's.
    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(tag: &str) -> Result<TestDir, OwnError> {
        let parent = Self::temp_for_test()?;
        let (name, dir) = parent.make_fresh_dir(&format!("ral-test-{tag}-"))?;
        Ok(TestDir {
            dir,
            _removal: Removal { parent, name },
        })
    }

    /// Create a directory exclusively; try a fresh name on collision.
    ///
    /// # Errors
    /// `AlreadyExists` where every name tried was taken; the make's.
    #[cfg(any(test, feature = "test-util"))]
    fn make_fresh_dir(&self, prefix: &str) -> Result<(EntryName, Self), OwnError> {
        let mut tries = 0;
        loop {
            let name = EntryName::fresh(prefix)
                .map_err(|e| io_at(OwnAct::Make, &self.path().join(prefix), e.into()))?;
            match self.create_entry(&name, Visibility::Private) {
                Ok(dir) => return Ok((name, dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries + 1 < MAKE_TRIES => {
                    tries += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    // ── Operations on one entry ──

    /// The spelling of the entry `name`.
    fn at(&self, name: &EntryName) -> PathBuf {
        self.path().join(name.as_os_str())
    }

    /// `name` as an entry name; an error of `act` where it is none.
    fn entry(&self, act: OwnAct, name: &str) -> Result<EntryName, OwnError> {
        EntryName::parse(OsStr::new(name))
            .map_err(|e| io_at(act, &self.path().join(name), e.into()))
    }

    /// The OS's refusal of `act` at the entry `name`.
    fn failed(&self, act: OwnAct, name: &EntryName, error: io::Error) -> OwnError {
        io_at(act, &self.at(name), error)
    }

    /// The directory below, one step down, as [`dir`](Self::dir) reaches it.
    fn descend(&self, name: &EntryName) -> Result<Self, OwnError> {
        match self.0.dir.open_dir(name) {
            Ok(dir) => Ok(Self::new(writing(dir), self.0.path.join(name))),
            // The step refuses a link and any other non-directory alike.
            Err(e) if e.kind() == io::ErrorKind::NotADirectory && self.is_link(name) => {
                Err(OwnError::Linked(self.at(name)))
            }
            Err(e) => Err(self.failed(OwnAct::Open, name, e)),
        }
    }

    /// [`descend`](Self::descend), the directory made where absent.
    fn make_entry(&self, name: &EntryName, visibility: Visibility) -> Result<Self, OwnError> {
        match self.descend(name) {
            Err(OwnError::Io { error, .. }) if error.kind() == io::ErrorKind::NotFound => {}
            found => return found,
        }
        match self.create_entry(name, visibility) {
            // Another process made it first: it is there now.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.descend(name),
            made => made,
        }
    }

    fn create_entry(&self, name: &EntryName, visibility: Visibility) -> Result<Self, OwnError> {
        writing(self.0.dir.absent(name.clone()))
            .create_dir(visibility)
            .map(|dir| Self::new(writing(dir), self.0.path.join(name)))
            .map_err(|error| self.failed(OwnAct::Make, name, error))
    }

    /// The entry `name` as the walk finds it, nothing followed: the object it
    /// is, or the create target it would be.
    fn find(&self, act: OwnAct, name: &EntryName) -> Result<Located<Writing>, OwnError> {
        (self.0.dir.target(name, LeafMode::NoFollow))
            .map(writing)
            .map_err(|e| self.failed(act, name, e))
    }

    /// Whether a link is at `name`.
    fn is_link(&self, name: &EntryName) -> bool {
        self.find(OwnAct::Open, name)
            .is_ok_and(|found| found.trace().kind() == Some(Kind::Symlink))
    }

    /// [`find`](Self::find) with symlink entries refused.
    fn unlinked(&self, act: OwnAct, name: &EntryName) -> Result<Located<Writing>, OwnError> {
        let found = self.find(act, name)?;
        if found.trace().kind() == Some(Kind::Symlink) {
            return Err(OwnError::Linked(self.at(name)));
        }
        Ok(found)
    }

    /// A read handle on the entry `name`.
    fn opened(&self, act: OwnAct, name: &EntryName) -> Result<File, OwnError> {
        (self.unlinked(act, name)?)
            .read()
            .map_err(|e| self.failed(act, name, e))
    }

    /// The entry `name` opened for `access`, made where absent.
    fn open_made(
        &self,
        name: &str,
        access: Access,
        visibility: Visibility,
    ) -> Result<File, OwnError> {
        let name = self.entry(OwnAct::Open, name)?;
        let mut tries = 1;
        loop {
            let opened = (self.unlinked(OwnAct::Open, &name)?).open_data(access, visibility);
            match opened {
                // Another process made it between the walk and the make.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < MAKE_TRIES => {
                    tries += 1;
                }
                opened => return opened.map_err(|e| self.failed(OwnAct::Open, &name, e)),
            }
        }
    }

    /// [`remove`](Self::remove), for an entry name.
    fn remove_entry(&self, name: &EntryName) -> Result<(), OwnError> {
        let Ok(removed) = (self.find(OwnAct::Remove, name)?)
            .remove_all(|child| Ok::<_, std::convert::Infallible>(writing(child)));
        match removed {
            Err((_, e)) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed.map_err(|(at, e)| io_at(OwnAct::Remove, at.as_path(), e)),
        }
    }
}

impl fmt::Display for OwnDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shown(self.path()))
    }
}

impl fmt::Debug for OwnDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OwnDir").field(&shown(self.path())).finish()
    }
}

/// A directory made by [`OwnDir::for_test`], removed when dropped.  It
/// dereferences to the directory.
#[cfg(any(test, feature = "test-util"))]
pub struct TestDir {
    dir: OwnDir,
    // Declared after `dir`, so it runs once the handle is let go: Windows
    // will not remove a directory something holds.
    _removal: Removal,
}

#[cfg(any(test, feature = "test-util"))]
impl std::ops::Deref for TestDir {
    type Target = OwnDir;

    fn deref(&self) -> &OwnDir {
        &self.dir
    }
}

/// The removal of a test directory, from the directory it is in.
#[cfg(any(test, feature = "test-util"))]
struct Removal {
    parent: OwnDir,
    name: EntryName,
}

#[cfg(any(test, feature = "test-util"))]
impl Drop for Removal {
    fn drop(&mut self) {
        let removed = self.parent.remove_entry(&self.name);
        // Unix alone: Windows refuses to remove what something still holds.
        if cfg!(unix)
            && !std::thread::panicking()
            && let Err(e) = removed
        {
            panic!("a test directory is left behind: {e}");
        }
    }
}

// ── UserFile ──────────────────────────────────────────────────────────

/// User configuration at a path from the program's layout. Resolve it on
/// each operation with links followed. Replacement is staged beside the
/// target and preserves the link.
#[derive(Clone, Debug)]
pub struct UserFile {
    path: PathBuf,
}

impl UserFile {
    /// `name` in `app`'s directory under the host's `kind` base.
    ///
    /// # Errors
    /// [`OwnError::NoXdgBaseDir`].
    pub fn xdg(app: &'static str, kind: XdgKind, name: &'static str) -> Result<Self, OwnError> {
        let dir = app_dir(kind, app).ok_or(OwnError::NoXdgBaseDir(kind))?;
        Ok(Self {
            path: dir.join(name),
        })
    }

    /// `~/<name>`, the single-file form older loaders read; `None` with no home.
    pub fn home(name: &'static str) -> Option<Self> {
        host::home_dot(name).map(|path| Self { path })
    }

    /// `<dir>/<name>`, a fixed place an administrator writes for every user.
    pub fn fixed(dir: &'static str, name: &'static str) -> Self {
        Self {
            path: PathBuf::from(dir).join(name),
        }
    }

    /// Where it is spelled, for a message or a source's origin.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its text, links followed; `None` where nothing is.
    ///
    /// # Errors
    /// [`OwnError::Dangling`] for a link to nothing; `InvalidData` for text
    /// that is not UTF-8; the read's.
    pub fn read(&self) -> Result<Option<String>, OwnError> {
        let outcome = walk(&anchored(&self.path)?, LeafMode::Follow);
        let Some(found) = self.reached(outcome)? else {
            return Ok(None);
        };
        let failed = |e| io_at(OwnAct::Read, &self.path, e);
        let mut text = String::new();
        (reading(found).read().map_err(failed)?)
            .read_to_string(&mut text)
            .map_err(failed)?;
        Ok(Some(text))
    }

    /// Replace it with `text` whole, through any link: staged beside the file
    /// the link reaches, renamed over it, its owner and mode kept, and its group
    /// where permitted.  The directory is made where absent.
    ///
    /// # Errors
    /// Where the file the link reaches cannot be replaced, an error naming it
    /// and saying where to change it instead; [`OwnError::Dangling`] for a
    /// link to a name beneath a directory that is not there; the make's and
    /// the write's.
    pub fn replace(&self, text: &str) -> Result<(), OwnError> {
        let (dir, name) = self.placed()?;
        let target = (dir.target(&name, LeafMode::Follow))
            .map(writing)
            .map_err(|e| walked(OwnAct::Write, &self.path, e))?;
        let to = target.linked_to().map(Path::to_path_buf);
        let failed = |error| OwnError::Io {
            act: OwnAct::Write,
            at: self.path.clone(),
            to: to.clone(),
            error,
        };
        let mut staged = target.stage(Visibility::Public).map_err(failed)?;
        staged.file().write_all(text.as_bytes()).map_err(failed)?;
        staged.publish().map_err(failed)
    }

    /// Create with `text` if absent, creating parent directories as needed.
    /// Return `false` for an existing entry, including a dangling link.
    ///
    /// # Errors
    /// The make's and the write's.
    pub fn seed(&self, text: &str) -> Result<bool, OwnError> {
        let (dir, name) = self.placed()?;
        let found = (dir.target(&name, LeafMode::NoFollow))
            .map(writing)
            .map_err(|e| walked(OwnAct::Make, &self.path, e))?;
        let mut file = match found.create_new(Visibility::Public) {
            Ok(file) => file,
            // Something is there, or another process seeded it between the
            // walk and the make.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(io_at(OwnAct::Make, &self.path, e)),
        };
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        if let Err(e) = written {
            drop(file);
            // Remove an incomplete seed on write failure.
            let _ = (dir.locate(&name, LeafMode::NoFollow))
                .map(writing)
                .and_then(|leaf| leaf.remove());
            return Err(io_at(OwnAct::Write, &self.path, e));
        }
        Ok(true)
    }

    /// The directory the file sits in, made where absent and held, and the
    /// file's name in it.
    fn placed(&self) -> Result<(Dir<Writing>, EntryName), OwnError> {
        let spelling = anchored(&self.path)?;
        let (Some(dir), Some(name)) = (
            spelled_parent(spelling.as_path()).and_then(LexicalPath::absolute),
            file_name(spelling.as_path()),
        ) else {
            let error = io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::fact::PathIoLeaf::NoFileEntry,
            );
            return Err(io_at(OwnAct::Open, &self.path, error));
        };
        let name = EntryName::parse(name).map_err(|e| io_at(OwnAct::Open, &self.path, e.into()))?;
        Ok((made(&dir, dir.as_path())?, name))
    }

    /// What a walk of the file reached through its links: `None` where
    /// nothing is there.
    fn reached(&self, outcome: io::Result<Located>) -> Result<Option<Located>, OwnError> {
        match outcome {
            Ok(found) => match dangled(&self.path, &found) {
                Some(dangling) => Err(dangling),
                None => Ok(found.trace().kind().is_some().then_some(found)),
            },
            Err(e) => match walked(OwnAct::Read, &self.path, e) {
                // Nothing is beneath a file.
                OwnError::Io { error, .. }
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    Ok(None)
                }
                refused => Err(refused),
            },
        }
    }
}

// ── The files a user names ────────────────────────────────────────────

// `clippy.toml` bans the `*_named` calls: each caller names whose path it is.

/// A read handle and the identity of the same walked object.
fn opened_named(path: &Path) -> Result<(File, RealPath), OwnError> {
    let found =
        walk(&anchored(path)?, LeafMode::Follow).map_err(|e| walked(OwnAct::Open, path, e))?;
    if let Some(dangling) = dangled(path, &found) {
        return Err(dangling);
    }
    let real = found.real().clone();
    let file = reading(found)
        .read()
        .map_err(|e| io_at(OwnAct::Open, path, e))?;
    Ok((file, real))
}

/// The text of the file the user named, links followed; a relative `path` is
/// read against the process's cwd.
///
/// # Errors
/// [`OwnError::NoCwd`]; `NotFound`; [`OwnError::Dangling`] for a link to
/// nothing; `InvalidData` for text that is not UTF-8; the read's.
pub fn read_named(path: &Path) -> Result<String, OwnError> {
    site!(Silent::Read, read_named_source(path)).map(|(_, text)| text)
}

/// The text of a file that anybody may have laid at `path`, links followed; `None` where nothing is.
///
/// # Errors
/// What is no regular file, or holds more than `most` bytes; else as [`read_named`].
pub fn read_laid(path: &Path, most: u64) -> Result<Option<String>, OwnError> {
    let file = UserFile {
        path: path.to_owned(),
    };
    let Some(found) = file.reached(walk(&anchored(path)?, LeafMode::Follow))? else {
        return Ok(None);
    };
    let failed = |e| io_at(OwnAct::Read, path, e);
    let laid = reading(found).read_regular().map_err(failed)?;
    let mut text = String::new();
    (laid.take(most + 1).read_to_string(&mut text)).map_err(failed)?;
    if text.len() as u64 > most {
        let why = format!("it holds more than {most} bytes");
        return Err(failed(io::Error::other(why)));
    }
    Ok(Some(text))
}

/// The user's source text and its real path, from the same held object.
/// A relative `path` is read against the process's cwd, before any shell boot.
///
/// # Errors
/// As [`read_named`].
pub fn read_named_source(path: &Path) -> Result<(RealPath, String), OwnError> {
    let (file, real) = opened_named(path)?;
    let text = crate::io::read_text(file).map_err(|e| io_at(OwnAct::Read, path, e))?;
    Ok((real, text))
}

/// A read handle on the file the user named, links followed.
///
/// # Errors
/// [`OwnError::NoCwd`]; `NotFound`; [`OwnError::Dangling`] for a link to
/// nothing; the open's.
pub fn open_named(path: &Path) -> Result<File, OwnError> {
    opened_named(path).map(|(file, _)| file)
}

/// What the user's name reaches, links followed; `None` where nothing is, a
/// link to nothing included.
pub fn kind_named(path: &Path) -> Option<Kind> {
    walk(&anchored(path).ok()?, LeafMode::Follow)
        .ok()?
        .trace()
        .kind()
}

/// Exclusively create the user-named file for writing.
///
/// # Errors
/// [`OwnError::NoCwd`], `AlreadyExists` for any existing entry (including a
/// link), or an OS create error.
pub fn create_named(path: &Path) -> Result<File, OwnError> {
    let found =
        walk(&anchored(path)?, LeafMode::NoFollow).map_err(|e| walked(OwnAct::Make, path, e))?;
    writing(found)
        .create_new(Visibility::Public)
        .map_err(|e| io_at(OwnAct::Make, path, e))
}

/// Save `bytes` as a new file in the user's `folder`, which must be there, at
/// `name` or a numbered one beside it, marked as come from elsewhere. Returns
/// the name it took.
///
/// # Errors
/// [`OwnError::NoCwd`]; the walk's; and [`OwnDir::publish_beside`]'s.
pub fn download(folder: &Path, name: &str, bytes: &[u8]) -> Result<String, OwnError> {
    let spelling = anchored(folder)?;
    let dir = walk_dir(&spelling).map_err(|e| walked(OwnAct::Open, folder, e))?;
    let dir = OwnDir::new(writing(dir), spelling);
    let (saved, file) = dir.publish_beside(name, bytes, Visibility::Public)?;
    // The file is there: a failure told now would have it saved twice.
    let _ = dir.sync();
    mark_foreign(&file, &dir.path().join(&saved));
    Ok(saved)
}

/// Quarantine `file`, as a browser does.
#[cfg(target_os = "macos")]
fn mark_foreign(file: &File, _at: &Path) {
    let seconds = std::time::UNIX_EPOCH
        .elapsed()
        .map_or(0, |since| since.as_secs());
    let mark = format!("0081;{seconds:08x};ral;");
    // Some disks hold no marks.
    let _ = rustix::fs::fsetxattr(
        file,
        c"com.apple.quarantine",
        mark.as_bytes(),
        rustix::fs::XattrFlags::empty(),
    );
}

/// Put the file at `at` in the Internet zone, as a browser does.
#[cfg(windows)]
fn mark_foreign(_file: &File, at: &Path) {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

    let mut stream = at.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let mut options = std::fs::OpenOptions::new();
    options
        .write(true)
        .create(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let opened = site!(Silent::Write, options => open(stream));
    // Some disks hold no marks.
    let _ = opened.and_then(|mut zone| zone.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n"));
}

/// No mark is known here.
#[cfg(not(any(target_os = "macos", windows)))]
const fn mark_foreign(_file: &File, _at: &Path) {}
