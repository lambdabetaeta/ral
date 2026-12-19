//! Resolve written paths and selectors against the receiving environment.
//!
//! A written path carries a base and a payload: `absolute /usr`, `cwd src`,
//! `home .ssh`, `tempdir .`, `scratch .`, `gitdir .` or `xdg-NAME sub`.
//! Later cwd or environment changes do not affect the resolved grant.
//! XDG uses Linux defaults on every platform ([`crate::host`]).
//!
//! An `absolute` payload is classified on the raw string, before any folding,
//! host first, so that one profile loads on both platforms: live if absolute
//! under this host's rules, dead (a grant naming no path here) if absolute
//! only under the other platform's, refused if under neither.  `/x` is
//! POSIX-absolute and names no drive, `C:\x` and `\\srv\sh\x` are
//! Windows-absolute, and a well-formed `//srv/sh/x` is both, so live on both.
//! A UNC root, plain or verbatim (`\\?\UNC\srv\sh`), needs a server and a
//! share, neither `.` nor `..`; a bare `\\` or `//` is none, and no `\\?\`
//! or `\\.\` path is read as anything but a drive path or such a root.  A
//! head of two mixed separators, `/\x` or `\/srv/sh`, is refused on every
//! host: Windows reads it as a UNC or device head, POSIX as something else.
//! A subpath is judged lexically, so that a profile fails alike everywhere.
//! `~` and `xdg:NAME` are expanded by the resolver at run time, never in a
//! grant, and are refused under every tag.
//!
//! An `xdg-*` path must resolve within the resolved home directory. A `.git`
//! pointer is accepted only if the git directory identifies the working tree
//! in return. `scratch` comes from the session; `tempdir` comes from the host.

use super::Polar;
use super::toolchains::{self, Toolchain};
use crate::authority::policy::{GrantPath, Ungoverned};
use crate::data::FOValue;
use crate::data::datum::{Datum, bare, payload, tag, tagged, unknown_tag};
use crate::environ::EnvVars;
use crate::error::Error;
use crate::fact::{
    DecodeFailure, GitPointerFailure, GrantFailure, HomeClassification, InvalidCause,
    MissingGrantBase, PathFailure, Projection, Reason, RuntimeSigilFailure, WorldRelation,
};
use crate::path::git::{BadPointer, Pointer, discover_git_dir};
use crate::path::{
    AbsolutePathRefusal, CwdPath, GrantSpelling, LeafMode, LexicalPath, PathRules, RealPath,
    SigilHead, Trace, XdgKind, classify_subpath, grant_eligibility, resolve_xdg_in, shown, walk,
    walk_lenient, windows_components,
};
use crate::site::{Silent, site};
use crate::text::code;
use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::Path;
use std::str::FromStr;
use strum::VariantArray;

pub(crate) fn grant_error(cause: GrantFailure) -> Error {
    Error::invalid("grant", InvalidCause::Grant(cause))
}

/// `error` one step deeper into the grant value: `step` leads to where it stood.
fn at(mut error: Error, step: Projection) -> Error {
    if let Reason::Invalid(failure) = &mut error.reason {
        failure.located.path.insert(0, step);
    }
    error
}

pub(crate) fn at_field(error: Error, field: &str) -> Error {
    at(error, Projection::Field(field.into()))
}

pub(crate) fn at_index(error: Error, index: usize) -> Error {
    at(error, Projection::Index(index.into()))
}

pub(crate) fn at_payload(error: Error, tag: &str) -> Error {
    at(error, Projection::Payload(tag.into()))
}

/// A path as written in a grant. Only `Absolute` takes an absolute payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenPath {
    pub base: PathBase,
    pub payload: String,
}

/// The tag that determines how a written path is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathBase {
    Absolute,
    Cwd,
    Home,
    Tempdir,
    Scratch,
    Gitdir,
    Xdg(XdgKind),
}

impl PathBase {
    /// Path bases in their display order.
    pub fn all() -> impl Iterator<Item = Self> {
        [
            Self::Absolute,
            Self::Cwd,
            Self::Home,
            Self::Tempdir,
            Self::Scratch,
            Self::Gitdir,
        ]
        .into_iter()
        .chain(XdgKind::VARIANTS.iter().map(|&k| Self::Xdg(k)))
    }

    pub fn tag(self) -> Cow<'static, str> {
        match self {
            Self::Absolute => "absolute".into(),
            Self::Cwd => "cwd".into(),
            Self::Home => "home".into(),
            Self::Tempdir => "tempdir".into(),
            Self::Scratch => "scratch".into(),
            Self::Gitdir => "gitdir".into(),
            Self::Xdg(kind) => format!("xdg-{}", <&str>::from(kind)).into(),
        }
    }

    pub fn of_tag(tag: &str) -> Option<Self> {
        Self::all().find(|a| a.tag() == tag)
    }

    pub fn path(self, payload: impl Into<String>) -> WrittenPath {
        WrittenPath {
            base: self,
            payload: payload.into(),
        }
    }
}

impl PathBase {
    pub(crate) fn tags() -> Vec<String> {
        Self::all().map(|a| a.tag().into_owned()).collect()
    }
}

impl Datum for PathBase {
    fn encode(self) -> FOValue {
        tag(&self.tag(), None)
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = Self::tags();
        let (label, carried) = tagged(v, &tags)?;
        let base = Self::of_tag(label).ok_or_else(|| unknown_tag(label, &tags))?;
        bare(label, carried).map(|()| base)
    }
}

impl Datum for WrittenPath {
    fn encode(self) -> FOValue {
        tag(&self.base.tag(), Some(self.payload.encode()))
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = PathBase::tags();
        let (label, carried) = tagged(v, &tags)?;
        let base = PathBase::of_tag(label).ok_or_else(|| unknown_tag(label, &tags))?;
        payload(label, carried).map(|path: String| base.path(path))
    }
}

impl From<&GrantSpelling> for WrittenPath {
    fn from(written: &GrantSpelling) -> Self {
        PathBase::Absolute.path(written.shown())
    }
}

/// A set of directories the environment chooses, valid only under `dir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selector {
    /// Every absolute directory in the host's `$PATH`.
    Path,
    /// A package manager's, or the platform's, directories ([`Toolchain`]).
    Toolchain(Toolchain),
}

impl Selector {
    /// Every selector's name, as a grant spells it.
    pub fn names() -> impl Iterator<Item = &'static str> {
        std::iter::once("path").chain(Toolchain::VARIANTS.iter().map(|&t| <&str>::from(t)))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Toolchain(t) => t.into(),
        }
    }
}

impl FromStr for Selector {
    type Err = strum::ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "path" => Ok(Self::Path),
            _ => s.parse().map(Self::Toolchain),
        }
    }
}

impl Datum for Selector {
    fn encode(self) -> FOValue {
        tag(self.name(), None)
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let names: Vec<_> = Self::names().collect();
        let (label, carried) = tagged(v, &names)?;
        let selector = label.parse().map_err(|_| unknown_tag(label, &names))?;
        bare(label, carried).map(|()| selector)
    }
}

/// A spelling whose walk failed for a reason that is no absent or
/// unenterable tail.
pub(crate) fn unwalkable(written: &GrantSpelling, error: &std::io::Error) -> Error {
    grant_error(GrantFailure::Unwalkable {
        path: written.into(),
        cause: Box::new(crate::io::failure(error)),
    })
}

/// An exclusion of the filesystem root.
pub(crate) fn root_exclusion(written: &GrantSpelling) -> Error {
    grant_error(GrantFailure::RootExclusion(written.into()))
}

/// The root is a directory, not a program.
pub(crate) fn root_program(written: &GrantSpelling) -> Error {
    grant_error(GrantFailure::ProgramIsDirectory(
        crate::authority::grant::value::Target::File(written.into()),
    ))
}

fn bad_pointer(BadPointer { dot_git, why }: BadPointer) -> Error {
    let cause = match why {
        Pointer::Unclaimed(target) => GitPointerFailure::Unclaimed(shown(target)),
        Pointer::NoGitdirLine => GitPointerFailure::NoGitdirLine,
        Pointer::Unreadable(error) => {
            GitPointerFailure::Unreadable(Box::new(crate::io::failure(&error)))
        }
    };
    grant_error(GrantFailure::GitPointer {
        path: shown(dot_git),
        cause,
    })
}

/// The file at `path`, read under no grant: what git discovery reads at
/// session start, before any grant governs.
fn ungoverned(path: &LexicalPath) -> std::io::Result<String> {
    let file = site!(
        Silent::GitDiscoveryRead,
        Ungoverned::read(walk(path, LeafMode::Follow)?)
    );
    std::io::read_to_string(file.read()?)
}

/// A resolved path, or `/` interpreted without a host walk ([`Polar::root`]).
pub(crate) enum Placed<W: Polar> {
    Root,
    Walked(GrantPath<W>),
}

impl<W: Polar> Placed<W> {
    /// An `absolute` payload.  The root spelling names everywhere on every
    /// host and is classified by neither host's rules; every other payload is
    /// classified before it is folded, so no foreign or malformed spelling can
    /// fold to `/`.  `Ok(None)` is the dead grant.
    ///
    /// # Errors
    /// A payload absolute under neither platform's rules, or whose walk fails.
    pub(crate) fn absolute(raw: &str) -> Result<Option<Self>, Error> {
        if raw == "/" {
            return Ok(Some(Self::Root));
        }
        live_absolute(raw, PathRules::HOST)?
            .then(|| {
                spelling(raw)
                    .and_then(GrantPath::<W>::walked)
                    .map(Self::Walked)
            })
            .transpose()
    }

    /// What the polarity makes of it.
    ///
    /// # Errors
    /// What the polarity refuses of the root.
    pub(crate) fn grant(self) -> Result<GrantPath<W::Grant>, Error> {
        match self {
            Self::Root => W::root(GrantSpelling::root()),
            Self::Walked(path) => W::grant(path),
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn written(&self) -> GrantSpelling {
        match self {
            Self::Root => GrantSpelling::root(),
            Self::Walked(path) => path.written.clone(),
        }
    }
}

/// The environment, working directory and session scratch used to resolve a grant.
#[derive(Debug, Clone)]
pub struct GrantResolver {
    env: EnvVars,
    cwd: CwdPath,
    scratch: Option<String>,
}

impl GrantResolver {
    pub fn at(env: EnvVars, cwd: CwdPath) -> Self {
        Self {
            env,
            cwd,
            scratch: None,
        }
    }

    /// Use this session scratch directory for `scratch` paths.
    #[must_use]
    pub fn with_scratch(mut self, scratch: Option<impl Into<String>>) -> Self {
        self.scratch = scratch.map(Into::into);
        self
    }

    pub fn scratch(&self) -> Option<&str> {
        self.scratch.as_deref()
    }

    /// The base directory for `cwd` paths and `gitdir` discovery.
    pub fn cwd(&self) -> &CwdPath {
        &self.cwd
    }

    /// The environment overlay takes precedence over the host.
    pub(crate) fn var(&self, key: &str) -> Option<String> {
        self.env.get_or_host(key)
    }

    fn home(&self) -> Option<String> {
        self.env.home()
    }

    /// The home, walked: where the escape guards ask what lies within it.
    fn home_dir(&self) -> Result<Option<Home>, Error> {
        self.home().as_deref().map(Home::of).transpose()
    }

    /// Resolve an allowance's spelling. `None` denotes a foreign absolute path.
    ///
    /// # Errors
    /// As [`Self::walked`].
    #[cfg(any(test, feature = "test-util"))]
    pub fn resolve_path(&self, path: &WrittenPath) -> Result<Option<GrantSpelling>, Error> {
        Ok(self.walked::<Trace>(path)?.map(|placed| placed.written()))
    }

    /// Resolve and walk a path, retaining the evidence required by its polarity.
    ///
    /// # Errors
    /// An invalid payload, base, or walk.
    pub(crate) fn walked<W: Polar>(&self, path: &WrittenPath) -> Result<Option<Placed<W>>, Error> {
        let tag = path.base.tag();
        let sub = || subpath(&tag, &path.payload);
        let spelling = match path.base {
            PathBase::Absolute => return Placed::absolute(&path.payload),
            PathBase::Cwd => join_sub(self.cwd.as_path(), sub()?)?,
            PathBase::Tempdir => join_sub(crate::host::temp_dir(), sub()?)?,
            PathBase::Scratch => {
                let sub = sub()?;
                join_sub(self.scratch().ok_or_else(scratch_unknown)?, sub)?
            }
            PathBase::Gitdir => {
                let sub = sub()?;
                let cwd = self.cwd.as_path();
                let base = discover_git_dir(cwd, ungoverned)
                    .map_err(bad_pointer)?
                    .unwrap_or_else(|| cwd.to_path_buf());
                join_sub(base, sub)?
            }
            PathBase::Home => {
                let sub = sub()?;
                join_sub(self.home().ok_or_else(home_unknown)?, sub)?
            }
            PathBase::Xdg(kind) => return self.xdg::<W>(kind, sub()?).map(Some),
        };
        GrantPath::<W>::walked(anchored(&tag, spelling)?)
            .map(Placed::Walked)
            .map(Some)
    }

    /// Resolve the directories named by a selector.
    ///
    /// # Errors
    /// `path` over a `$PATH` with no absolute entry, or a `$PATH` entry or
    /// toolchain directory that names a filesystem root, the home or its ancestor.
    pub(crate) fn selector<W: Polar>(
        &self,
        selector: Selector,
    ) -> Result<Vec<GrantPath<W::Grant>>, Error> {
        let home = self.home_dir()?;
        match selector {
            Selector::Path => {
                let path = self.var("PATH").unwrap_or_default();
                path_dirs_in::<W>(OsStr::new(&path), home.as_ref())
            }
            Selector::Toolchain(t) => toolchains::expand_in::<W>(t, |k| self.var(k), home.as_ref()),
        }
    }

    /// XDG containment compares the resolved positions of the path and home.
    fn xdg<W: Polar>(&self, kind: XdgKind, sub: &str) -> Result<Placed<W>, Error> {
        let home = self.home_dir()?.ok_or_else(home_unknown)?;
        let base =
            resolve_xdg_in(|k| self.var(k), kind, Some(&home.spelled)).ok_or_else(home_unknown)?;
        let tag = PathBase::Xdg(kind).tag();
        let resolved = GrantPath::<W>::walked(anchored(&tag, join_sub(base, sub)?)?)?;
        let lands = resolved.real.followed().real();
        if home.real.as_ref().is_some_and(|home| home.contains(lands)) {
            return Ok(Placed::Walked(resolved));
        }
        Err(self.outside_home(kind, &home, &resolved))
    }

    fn outside_home<W: Polar>(&self, kind: XdgKind, home: &Home, resolved: &GrantPath<W>) -> Error {
        grant_error(GrantFailure::OutsideHome {
            base: PathBase::Xdg(kind),
            written: resolved.written.shown(),
            resolved: resolved.real.followed().real().to_string(),
            home: shown(&home.spelled),
            xdg: self.var(kind.env_var()).filter(|value| !value.is_empty()),
            classification: if home.real.is_some() {
                HomeClassification::Absolute
            } else {
                HomeClassification::Relative
            },
        })
    }
}

/// The home directory: as spelled, and where its walk lies, `None` for one
/// that is not absolute and so lies nowhere.
#[derive(Debug, Clone)]
pub(crate) struct Home {
    pub(crate) spelled: String,
    pub(crate) real: Option<RealPath>,
}

impl Home {
    /// `spelled`, walked.
    ///
    /// # Errors
    /// A home whose walk fails, named.
    pub(crate) fn of(spelled: &str) -> Result<Self, Error> {
        let written = GrantSpelling::from_surface(spelled);
        let real = written
            .is_absolute()
            .then(|| walk_lenient(&written.lexical(), LeafMode::Follow))
            .transpose()
            .map_err(|e| unwalkable(&written, &e))?
            .map(|trace| trace.real().clone());
        Ok(Self {
            spelled: spelled.into(),
            real,
        })
    }
}

/// A relative base would leave the grant dependent on the cwd at check time.
fn anchored(tag: &str, spelling: GrantSpelling) -> Result<GrantSpelling, Error> {
    if spelling.is_absolute() {
        return Ok(spelling);
    }
    Err(grant_error(GrantFailure::RelativeBase {
        base: PathBase::of_tag(tag).expect("a path base tag"),
        path: spelling.shown(),
    }))
}

/// Whether the raw `absolute` payload is a live path under `rules`, judged
/// before any folding: host folding would read `C:/../x` on POSIX as the
/// relative `x`.  A malformed root, or a head of two mixed separators
/// (`/\x`, `\/x`), is refused first, though Windows would read either as
/// absolute: the mixed head is one spelling POSIX and Windows read as
/// different paths, and refusing it on every host keeps a profile portable.
/// Then host first: live when [`grant_eligibility`] admits `rules`,
/// `Ok(false)` (the dead grant) when only the other platform's, refused when
/// under neither.
///
/// # Errors
/// A run-time prefix, a root-relative `\x`, a malformed UNC, verbatim or
/// device root, a head of two mixed separators, or a relative or
/// drive-relative path.
pub(crate) fn live_absolute(raw: &str, rules: PathRules) -> Result<bool, Error> {
    if let Some(err) = runtime_prefix(raw) {
        return Err(err);
    }
    live_under(raw, rules).map_err(|why| not_absolute(raw, why))
}

/// Whether `raw` is live under `rules`, by [`grant_eligibility`]: the one
/// classification of an absolute spelling, a grant's payload or a host's path.
fn live_under(raw: &str, rules: PathRules) -> Result<bool, AbsolutePathRefusal> {
    let live = grant_eligibility(raw)?.admits(rules);
    if live {
        debug_assert!(
            rules != PathRules::Windows || windows_components(raw.as_bytes()).next().is_some(),
            "a live Windows root must name a component, or it prefixes every path"
        );
    }
    Ok(live)
}

/// Read a host path as an absolute grant spelling. A foreign root is an error
/// for host-supplied paths, including exclusions.
///
/// # Errors
/// A non-UTF-8 spelling, malformed root or path not absolute on this host.
pub fn host_absolute(path: &Path) -> Result<GrantSpelling, Error> {
    let text = crate::path::utf8(path)
        .map_err(|e| Error::invalid("grant", InvalidCause::Path(PathFailure::from(&e))))?;
    match live_under(text, PathRules::HOST) {
        Ok(true) => spelling(path),
        Ok(false) => Err(not_absolute(text, AbsolutePathRefusal::ForeignOrRelative)),
        Err(why) => Err(not_absolute(text, why)),
    }
}

/// What is wrong with `raw` as an absolute path, by its [`AbsolutePathRefusal`]: a
/// malformed or mixed head, or one absolute under neither platform's rules.
fn not_absolute(raw: &str, cause: AbsolutePathRefusal) -> Error {
    grant_error(GrantFailure::AbsolutePath {
        raw: raw.into(),
        cause,
    })
}

/// A relative subpath, judged lexically so that a profile fails alike on
/// every platform: the empty string, a leading separator and a drive prefix
/// are refused, where `Path::join` would strip, replace or ignore them.
fn subpath<'a>(tag: &str, s: &'a str) -> Result<&'a str, Error> {
    if let Some(err) = runtime_prefix(s) {
        return Err(err);
    }
    classify_subpath(s).map(|()| s).map_err(|cause| {
        grant_error(GrantFailure::Subpath {
            base: PathBase::of_tag(tag).expect("a path base tag"),
            raw: s.into(),
            cause,
        })
    })
}

fn runtime_prefix(s: &str) -> Option<Error> {
    let head = SigilHead::of_for(s, PathRules::Windows)?;
    Some(grant_error(GrantFailure::RuntimeSigil(match head {
        SigilHead::Tilde(tilde) => RuntimeSigilFailure::Tilde(tilde.suffix.unwrap_or_default()),
        SigilHead::Xdg(kind, suffix) => RuntimeSigilFailure::Xdg {
            kind,
            suffix: suffix.unwrap_or_default().into(),
        },
        SigilHead::UnknownXdg => RuntimeSigilFailure::UnknownXdg(s.into()),
    })))
}

fn home_unknown() -> Error {
    grant_error(GrantFailure::MissingBase(MissingGrantBase::Home))
}

fn scratch_unknown() -> Error {
    grant_error(GrantFailure::MissingBase(MissingGrantBase::Scratch))
}

fn join_sub(base: impl AsRef<Path>, sub: &str) -> Result<GrantSpelling, Error> {
    spelling(base.as_ref().join(sub))
}

fn spelling(path: impl AsRef<Path>) -> Result<GrantSpelling, Error> {
    GrantSpelling::from_path(path.as_ref())
        .map_err(|error| Error::invalid("grant", InvalidCause::Path(PathFailure::from(&error))))
}

/// What `dir` is, if the world: a root (a drive's under Windows rules), the
/// home or an ancestor of it, where running reads would read everything.  By
/// containment of positions, as [`GrantResolver::xdg`] judges, so a symlinked
/// home is caught.
pub(super) fn the_world(dir: &RealPath, home: Option<&RealPath>) -> Option<WorldRelation> {
    match home {
        _ if dir.is_root() => Some(WorldRelation::Root),
        Some(home) if dir == home => Some(WorldRelation::Home),
        Some(home) if dir.contains(home) => Some(WorldRelation::AncestorOfHome),
        _ => None,
    }
}

/// A directory chosen for `selector` that is [`the_world`], judged where its
/// walk landed.  `subject` says what chose it; `advice` says what to check;
/// each is asked only for a refusal.
///
/// # Errors
/// `dir` is a filesystem root, the home or an ancestor of it.
pub(super) fn refuse_the_world(
    selector: Selector,
    requested: &GrantSpelling,
    subject: impl FnOnce() -> String,
    advice: impl FnOnce() -> String,
    dir: &Trace,
    home: Option<&Home>,
) -> Result<(), Error> {
    let Some(what) = the_world(dir.real(), home.and_then(|h| h.real.as_ref())) else {
        return Ok(());
    };
    Err(grant_error(GrantFailure::WorldSelector {
        selector,
        requested: requested.shown(),
        relation: what,
    })
    .with_context(subject())
    .with_hint(advice()))
}

/// Classify PATH entries before folding, so an invalid head cannot fold to a
/// valid root. Relative entries are skipped; invalid or overbroad entries fail.
fn path_dirs_in<W: Polar>(
    path: &OsStr,
    home: Option<&Home>,
) -> Result<Vec<GrantPath<W::Grant>>, Error> {
    let dirs: Vec<_> = crate::path::path_entries(path)
        .filter(|entry| crate::path::is_absolute(entry))
        .map(|entry| {
            let subject = || format!("PATH holds {}", shown(&entry));
            let held = host_absolute(&entry).map_err(|e| {
                e.with_context(format!(
                    "{}, which {} cannot hold",
                    subject(),
                    code("`dir `path")
                ))
            })?;
            let dir = GrantPath::<W>::walked(held)?;
            refuse_the_world(
                Selector::Path,
                &dir.written,
                subject,
                || "Is PATH set correctly?".to_owned(),
                dir.real.followed(),
                home,
            )?;
            W::grant(dir)
        })
        .collect::<Result<_, _>>()?;
    if dirs.is_empty() {
        return Err(grant_error(GrantFailure::EmptyPathSelector));
    }
    Ok(dirs)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::policy::Extent;
    use crate::host::test_support::with_var;
    use crate::host::test_support::with_vars_cleared;
    use crate::path::{Excluded, expand_path_prefix};

    /// A fixture anchor written `/a/b`, as this host spells an absolute path:
    /// itself on Unix, `C:\a\b` on Windows.  Any other spelling is kept.
    fn native(anchor: &str) -> String {
        if cfg!(windows) && anchor.starts_with('/') {
            format!("C:{}", anchor.replace('/', "\\"))
        } else {
            anchor.to_owned()
        }
    }

    fn cwd_at(cwd: &str) -> CwdPath {
        CwdPath::new(native(cwd).into()).expect("a fixture cwd is absolute")
    }

    fn resolver_at(home: &str, cwd: &str) -> GrantResolver {
        GrantResolver::at(
            EnvVars::from_pairs([("HOME", native(home))]).unwrap(),
            cwd_at(cwd),
        )
    }

    fn resolved_paths(
        paths: &[WrittenPath],
        resolver: &GrantResolver,
    ) -> Result<Vec<String>, Error> {
        paths
            .iter()
            .filter_map(|path| resolver.resolve_path(path).transpose())
            .map(|path| path.map(GrantSpelling::into_string))
            .collect()
    }

    fn cwd(s: &str) -> WrittenPath {
        PathBase::Cwd.path(s)
    }

    fn abs(s: &str) -> WrittenPath {
        PathBase::Absolute.path(s)
    }

    fn xdg(kind: XdgKind, s: &str) -> WrittenPath {
        PathBase::Xdg(kind).path(s)
    }

    fn refusal(path: &WrittenPath, resolver: &GrantResolver) -> String {
        resolver
            .resolve_path(path)
            .unwrap_err()
            .describe()
            .into_owned()
    }

    /// A refusal's fix rides as its hint, never in its message.
    #[test]
    fn a_refusal_keeps_its_hint_out_of_its_message() {
        let refused = root_exclusion(&GrantSpelling::from_surface("/"));
        assert!(!refused.to_string().contains("hint"), "{refused}");
        assert_eq!(refused.reason.advice().len(), 1);
        assert!(
            refused.reason.advice()[0].contains("grant none"),
            "{refused}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_entries_naming_the_world_are_refused() {
        for (home, entry, what) in [
            ("/h", "/", "the filesystem root"),
            ("/h", "/h", "the home directory itself"),
            ("/home/a", "/home", "an ancestor of the home directory"),
        ] {
            let path = format!("/usr/bin:{entry}");
            let home = Home::of(home).unwrap();
            let err = path_dirs_in::<Trace>(OsStr::new(&path), Some(&home)).unwrap_err();
            assert_eq!(err.context(), Some(format!("PATH holds {entry}").as_str()));
            assert_eq!(err.hints(), [Box::<str>::from("Is PATH set correctly?")]);
            assert_eq!(err.reason.advice(), [] as [String; 0]);
            assert_eq!(
                err.reason,
                grant_error(GrantFailure::WorldSelector {
                    selector: Selector::Path,
                    requested: entry.into(),
                    relation: match what {
                        "the filesystem root" => WorldRelation::Root,
                        "the home directory itself" => WorldRelation::Home,
                        _ => WorldRelation::AncestorOfHome,
                    },
                })
                .reason
            );
            assert!(err.plain().contains("hint: Is PATH set correctly?"));
        }
    }

    /// A drive root holds its whole drive, so it is refused home bound or not.
    // Windows-only: the host's roots are what the refusal reads.
    #[cfg(windows)]
    #[test]
    fn path_entries_naming_a_drive_root_are_refused() {
        let home = Home::of(r"C:\Users\h").unwrap();
        for home in [None, Some(&home)] {
            let err = path_dirs_in::<Trace>(OsStr::new(r"C:\Windows;C:\"), home).unwrap_err();
            assert!(
                err.describe()
                    .contains("C:/ resolves to the filesystem root"),
                "{}",
                err.describe()
            );
        }
    }

    /// The audit's `D:\` with the home on `C:`, a drive no host need have.
    #[cfg(windows)]
    #[test]
    fn a_drive_root_off_the_home_is_the_world() {
        let home = RealPath::unwalked_for_test(r"C:\Users\h");
        let drive = RealPath::unwalked_for_test(r"D:\");
        for home in [None, Some(&home)] {
            assert_eq!(the_world(&drive, home), Some(WorldRelation::Root));
        }
    }

    #[cfg(windows)]
    #[test]
    fn share_roots_are_the_world_without_being_universal() {
        let home = RealPath::unwalked_for_test(r"C:\Users\h");
        for root in [r"\\srv\share\", r"\\?\UNC\srv\share\"] {
            let share = RealPath::unwalked_for_test(root);
            assert!(share.is_root());
            assert!(!share.is_universal());
            for home in [None, Some(&home)] {
                assert_eq!(the_world(&share, home), Some(WorldRelation::Root));
            }
        }
    }

    /// A malformed or non-UTF-8 entry invalidates the entire selector.
    #[test]
    fn path_entries_a_grant_cannot_hold_are_refused() {
        let malformed = if cfg!(windows) {
            r"C:\bin;\\\x\bin"
        } else {
            "/usr/bin:///x/bin"
        };
        let err = path_dirs_in::<Trace>(OsStr::new(malformed), None).unwrap_err();
        assert!(
            err.to_string().contains("no well-formed UNC"),
            "{}",
            err.to_string()
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(
                err.to_string().contains("PATH holds ///x/bin"),
                "the entry is named as written, unfolded: {err}"
            );
            let err =
                path_dirs_in::<Trace>(OsStr::from_bytes(b"/usr/bin:/\xff"), None).unwrap_err();
            assert!(
                err.to_string().contains("is not UTF-8"),
                "{}",
                err.to_string()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_homeless_path_is_refused_only_for_the_root() {
        let dirs = path_dirs_in::<Trace>(OsStr::new("/usr/bin:/h"), None).unwrap();
        let dirs: Vec<_> = dirs.iter().map(|d| d.written.as_str()).collect();
        assert_eq!(dirs, ["/usr/bin", "/h"]);
        assert!(path_dirs_in::<Trace>(OsStr::new("/usr/bin:/"), None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_home_subdirectory_on_path_is_accepted() {
        let home = Home::of("/h").unwrap();
        let path = OsStr::new("/usr/bin:/h/bin:relative");
        let dirs = path_dirs_in::<Trace>(path, Some(&home)).unwrap();
        let dirs: Vec<_> = dirs.iter().map(|d| d.written.as_str()).collect();
        assert_eq!(dirs, ["/usr/bin", "/h/bin"]);
    }

    #[test]
    fn a_scratch_path_with_no_scratch_is_refused() {
        let err = refusal(&PathBase::Scratch.path("."), &resolver_at("/h", "/cwd"));
        assert!(err.contains("no scratch directory"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn resolution_rejects_an_xdg_subpath_escaping_home() {
        let err = refusal(
            &xdg(XdgKind::Config, "../../../../etc"),
            &resolver_at("/h", "/cwd"),
        );
        assert!(err.contains("outside HOME"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn resolution_rejects_an_xdg_base_symlinked_out_of_home() {
        let home = tempfile::tempdir().unwrap();
        let link = home.path().join("link");
        std::os::unix::fs::symlink("/etc", &link).unwrap();
        let home_str = home.path().to_string_lossy().into_owned();
        let err = with_var("XDG_DATA_HOME", Some(&link.to_string_lossy()), || {
            refusal(&xdg(XdgKind::Data, "."), &resolver_at(&home_str, "/cwd"))
        });
        assert!(err.contains("outside HOME"), "{err}");
        assert!(
            err.contains("/etc"),
            "the message must name where it lands: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolution_accepts_an_xdg_base_under_a_symlinked_home() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let home_str = home.path().to_string_lossy().into_owned();
        with_var("XDG_DATA_HOME", Some(&data.to_string_lossy()), || {
            let paths = resolved_paths(&[xdg(XdgKind::Data, ".")], &resolver_at(&home_str, "/cwd"))
                .unwrap();
            let [accepted] = &*paths else {
                panic!("expected one resolved path: {paths:?}")
            };
            assert_eq!(
                std::fs::canonicalize(accepted).unwrap(),
                std::fs::canonicalize(&data).unwrap()
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn resolution_reads_xdg_from_the_overlay() {
        let home = tempfile::tempdir().unwrap();
        let (home, cfg) = (home.path().to_str().unwrap(), home.path().join("cfg"));
        let cfg = cfg.to_str().unwrap();
        let env = EnvVars::from_pairs([("HOME", home), ("XDG_CONFIG_HOME", cfg)]).unwrap();
        let resolver = GrantResolver::at(env, cwd_at("/cwd"));
        let paths = resolved_paths(&[xdg(XdgKind::Config, "probe")], &resolver).unwrap();
        assert_eq!(paths, [format!("{cfg}/probe")]);
    }

    #[cfg(windows)]
    #[test]
    fn resolution_accepts_xdg_under_a_drive_root_home() {
        with_var("XDG_DATA_HOME", None, || {
            let paths = resolved_paths(&[xdg(XdgKind::Data, ".")], &resolver_at(r"C:\", r"C:\cwd"))
                .unwrap();
            let [accepted] = &*paths else {
                panic!("expected one resolved path: {paths:?}")
            };
            assert!(
                accepted.to_ascii_uppercase().starts_with(r"C:\"),
                "{accepted}"
            );
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_relative_home_is_refused() {
        let err = refusal(&PathBase::Home.path("."), &resolver_at(r"\", r"C:\cwd"));
        assert!(err.contains("relative"), "{err}");
    }

    /// `Path::join` on a rooted suffix discards the base, so a subpath that
    /// leads with a separator must not name the root: it is refused, and the
    /// run-time half of expansion still answers alike.
    // Unix-only: Linux XDG defaults.
    #[cfg(unix)]
    #[test]
    fn xdg_subpath_cannot_discard_its_base() {
        with_var("XDG_CONFIG_HOME", None, || {
            let resolver = resolver_at("/h", "/cwd");
            let err = refusal(&xdg(XdgKind::Config, "/etc"), &resolver);
            assert!(err.contains("absolute"), "{err}");
            assert_eq!(
                expand_path_prefix("xdg:config//etc", &resolver.env),
                "/h/.config/etc"
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn cwd_dot_dot_leaves_the_working_directory() {
        let paths = resolved_paths(&[cwd("../x")], &resolver_at("/h", "/work/proj")).unwrap();
        assert_eq!(paths, vec!["/work/x".to_string()]);
    }

    /// Refused on every platform, judged lexically, so a profile fails alike
    /// everywhere.
    #[test]
    fn a_bad_subpath_is_refused_under_every_tag() {
        let scratch = std::env::temp_dir().join("a-session-scratch");
        let resolver = resolver_at("/h", "/cwd").with_scratch(Some(scratch.to_str().unwrap()));
        for sub in ["", "/x", r"\x", "C:x", r"C:\x", "c:/x"] {
            for path in [
                cwd(sub),
                PathBase::Home.path(sub),
                PathBase::Tempdir.path(sub),
                PathBase::Scratch.path(sub),
                PathBase::Gitdir.path(sub),
                xdg(XdgKind::Cache, sub),
            ] {
                assert!(
                    resolver.resolve_path(&path).is_err(),
                    "{path:?} should be refused"
                );
            }
        }
    }

    /// Every root kind, under both rules: `absolute` classifies as it did
    /// when POSIX absoluteness was "`/`, then a `Posix` or `Unc` root", now
    /// that it is the kernel's "opens with `/`".  The verbatim roots spelled
    /// with `/` stay dead on POSIX by the grant rule, the malformed ones stay
    /// refused by the well-formedness check, and a refusal is the one its
    /// root names.
    #[test]
    fn absolute_classification_survives_the_kernel_rule() {
        use PathRules::{Posix, Windows};
        const LIVE: Option<bool> = Some(true);
        const DEAD: Option<bool> = Some(false);
        const REFUSED: Option<bool> = None;
        for (raw, posix, windows) in [
            ("/x", LIVE, DEAD),
            ("/", LIVE, DEAD),
            ("//srv/sh/x", LIVE, LIVE),
            (r"\\srv\sh", DEAD, LIVE),
            (r"\\srv\sh\x", DEAD, LIVE),
            (r"\\?\C:\x", DEAD, LIVE),
            (r"\\?\C:\", DEAD, LIVE),
            ("//?/C:/x", DEAD, LIVE),
            (r"/\?\C:\x", DEAD, LIVE),
            (r"\/?\C:\x", DEAD, LIVE),
            (r"\\?\UNC\srv\sh", DEAD, LIVE),
            (r"\\?\unc\srv\sh\x", DEAD, LIVE),
            ("//?/UNC/srv/sh", DEAD, LIVE),
            (r"/\?/unc\srv/sh", DEAD, LIVE),
            (r"C:\x", DEAD, LIVE),
            ("c:/x", DEAD, LIVE),
            (r"\\", REFUSED, REFUSED),
            ("//", REFUSED, REFUSED),
            ("///x", REFUSED, REFUSED),
            (r"\\srv", REFUSED, REFUSED),
            (r"\\srv\", REFUSED, REFUSED),
            ("//srv", REFUSED, REFUSED),
            ("//srv/", REFUSED, REFUSED),
            (r"\\\srv\sh", REFUSED, REFUSED),
            ("///srv/sh", REFUSED, REFUSED),
            (r"\\?\", REFUSED, REFUSED),
            (r"\\?", REFUSED, REFUSED),
            (r"\\?\UNC\", REFUSED, REFUSED),
            (r"\\?\UNC\srv", REFUSED, REFUSED),
            (r"\\?\UNC\srv\", REFUSED, REFUSED),
            (r"\\?\UNC\?\sh", REFUSED, REFUSED),
            (r"\\?\UNC\.\sh", REFUSED, REFUSED),
            ("//?/UNC/", REFUSED, REFUSED),
            ("//?/UNC/srv", REFUSED, REFUSED),
            (r"\\?\C:", REFUSED, REFUSED),
            (r"\\?\x", REFUSED, REFUSED),
            ("//?/x", REFUSED, REFUSED),
            (r"/\?\x", REFUSED, REFUSED),
            (r"\\.\C:\x", REFUSED, REFUSED),
            (r"\\.\pipe\x", REFUSED, REFUSED),
            ("//./pipe/x", REFUSED, REFUSED),
            (r"\\?\?\x", REFUSED, REFUSED),
            (r"\x", REFUSED, REFUSED),
            (r"\", REFUSED, REFUSED),
            ("C:x", REFUSED, REFUSED),
            ("C:", REFUSED, REFUSED),
            ("x", REFUSED, REFUSED),
            ("./x", REFUSED, REFUSED),
            ("", REFUSED, REFUSED),
            (r"/\x", REFUSED, REFUSED),
            (r"/\srv\sh", REFUSED, REFUSED),
            (r"\/srv/sh", REFUSED, REFUSED),
            (r"\??\C:\x", REFUSED, REFUSED),
            ("/??/C:/x", LIVE, DEAD),
        ] {
            for (rules, want) in [(Posix, posix), (Windows, windows)] {
                let got = live_absolute(raw, rules);
                assert_eq!(got.as_ref().ok().copied(), want, "{raw} {rules:?}");
                if let Err(err) = got {
                    assert_eq!(
                        err.describe(),
                        not_absolute(raw, grant_eligibility(raw).unwrap_err()).describe(),
                        "{raw} {rules:?}"
                    );
                }
            }
        }
    }

    /// The dead grant is `Ok(None)`: it loads and names no path.
    #[test]
    fn a_foreign_rooted_absolute_is_dead_on_this_host() {
        let foreign = if cfg!(windows) { "/x" } else { r"C:\x" };
        assert!(
            resolver_at("/h", "/cwd")
                .resolve_path(&abs(foreign))
                .unwrap()
                .is_none()
        );
    }

    fn refused_as<W: Polar>(path: &WrittenPath) -> String {
        match resolver_at("/h", "/w")
            .walked::<W>(path)
            .and_then(|placed| placed.map(Placed::grant).transpose())
        {
            Err(e) => e.describe().into_owned(),
            Ok(_) => panic!("{path:?} was not refused"),
        }
    }

    /// A foreign spelling that folds to `/` under host rules is classified
    /// first, so it is dead and no root.
    #[cfg(unix)]
    #[test]
    fn a_foreign_spelling_that_folds_to_the_root_is_dead_not_universal() {
        for raw in ["//?/C:/../..", "//?/C:/..", r"\\?\C:\..\.."] {
            let resolver = resolver_at("/h", "/w");
            assert!(
                matches!(resolver.walked::<Trace>(&abs(raw)), Ok(None)),
                "{raw}"
            );
            assert!(
                matches!(resolver.walked::<Excluded>(&abs(raw)), Ok(None)),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_malformed_root_is_refused_before_any_fold() {
        for refusal in [
            refused_as::<Trace>(&abs("//")),
            refused_as::<Excluded>(&abs("//")),
        ] {
            assert!(refusal.contains("server and a share"), "{refusal}");
        }
    }

    #[test]
    fn the_root_spelling_is_everywhere_on_every_host() {
        let root = resolver_at("/h", "/w")
            .walked::<Trace>(&abs("/"))
            .unwrap()
            .unwrap();
        assert_eq!(root.grant().unwrap().real, Extent::Everywhere);
        assert!(refused_as::<Excluded>(&abs("/")).contains("filesystem root"));
        #[cfg(windows)]
        assert!(matches!(
            resolver_at("/h", "/w").walked::<Trace>(&abs("/x")),
            Ok(None)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_spelling_that_folds_to_the_root_is_the_root() {
        for raw in ["/..", "/./"] {
            let root = resolver_at("/h", "/w")
                .walked::<Trace>(&abs(raw))
                .unwrap()
                .unwrap();
            assert_eq!(root.grant().unwrap().real, Extent::Everywhere, "{raw}");
            assert!(
                refused_as::<Excluded>(&abs(raw)).contains("filesystem root"),
                "{raw}"
            );
        }
    }

    /// A path the host holds has no other platform: where a payload would
    /// be the dead grant, it is refused, never dropped.
    #[test]
    fn a_held_path_absolute_only_elsewhere_is_refused() {
        let foreign = if cfg!(windows) { "/x" } else { r"C:\x" };
        assert!(host_absolute(Path::new(foreign)).is_err());
        assert!(host_absolute(Path::new(r"\x")).is_err());
    }

    /// `\??\` is refused under every tag, saying what it is rather than
    /// that it names no drive.
    #[test]
    fn an_object_manager_path_is_refused_as_such() {
        let resolver = resolver_at("/h", "/cwd");
        for path in [abs(r"\??\C:\x"), cwd(r"\??\C:\x")] {
            let err = refusal(&path, &resolver);
            assert!(err.contains("NT object-manager path"), "{path:?}: {err}");
            assert!(!err.contains("names no drive"), "{path:?}: {err}");
        }
    }

    #[test]
    fn runtime_prefixes_are_refused_in_written_paths() {
        let resolver = resolver_at("/h", "/cwd");
        for path in [abs("~/x"), cwd("~/x"), PathBase::Home.path("~")] {
            let err = refusal(&path, &resolver);
            assert!(err.contains("`home x") || err.contains("`home ."), "{err}");
        }
        for path in [abs("xdg:config/x"), cwd("xdg:config/x")] {
            let err = refusal(&path, &resolver);
            assert!(err.contains("`xdg-config x"), "{err}");
        }
    }

    /// The grant rule reads a prefix under Windows rules on every host, so a
    /// backslash ends the `xdg:` name and follows a `~` as a `/` does.
    #[test]
    fn a_backslash_run_time_prefix_is_refused_on_every_host() {
        for (raw, want) in [(r"xdg:config\x", "`xdg-config x"), (r"~\x", "`home x")] {
            let err = runtime_prefix(raw).unwrap_or_else(|| panic!("{raw} is not a prefix"));
            assert!(err.describe().contains(want), "{raw}: {}", err.describe());
        }
    }

    #[test]
    fn an_unknown_xdg_prefix_is_refused_with_the_known_kinds() {
        let err = refusal(&cwd("xdg:cofnig/x"), &resolver_at("/h", "/cwd"));
        assert!(err.contains("xdg:cofnig"), "got {err}");
        assert!(err.contains("xdg-config"), "should list known kinds: {err}");
    }

    #[test]
    fn a_relative_home_is_refused() {
        let err = refusal(&PathBase::Home.path("x"), &resolver_at("rel", "/cwd"));
        assert!(err.contains("relative"), "{err}");
    }

    #[test]
    fn resolution_rejects_home_relative_paths_without_home() {
        let unbound = ["HOME", "USERPROFILE", "XDG_CONFIG_HOME"];
        with_vars_cleared(&unbound, || {
            let env = EnvVars::new();
            let resolver = GrantResolver::at(env.clone(), cwd_at("/cwd"));
            for path in [
                PathBase::Home.path(".gitconfig"),
                xdg(XdgKind::Config, "git"),
            ] {
                let err = refusal(&path, &resolver);
                assert!(err.contains("HOME is unset"), "{path:?}: {err}");
            }
            assert_eq!(expand_path_prefix("~/.gitconfig", &env), "~/.gitconfig");
            assert_eq!(expand_path_prefix("xdg:config/git", &env), "xdg:config/git");
        });
    }
}
