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
//! `~` and `xdg:NAME` are expanded where a word is written, never in a
//! grant, and are refused under every tag.
//!
//! An `xdg-*` path must resolve within the resolved home directory. A `.git`
//! pointer is accepted only if the git directory identifies the working tree
//! in return. `scratch` comes from the session; `tempdir` comes from the host.

use super::Polar;
use super::toolchains::{self, Toolchain};
use super::value::Item;
use crate::authority::policy::{
    Extent, FsAllow, FsLayer, FsOp, FsRules, Grant, GrantPath, GrantStack, Layer, Meet, ReadRegion,
    Rewritable, Ungoverned, any, places, replaceable,
};
use crate::data::FOValue;
use crate::data::datum::{Datum, bare, payload, tag, tagged, unknown_tag};
use crate::environ::EnvVars;
use crate::error::Error;
use crate::fact::{
    DecodeFailure, GitPointerFailure, GrantFailure, HomeClassification, InvalidCause,
    MissingGrantBase, PathFailure, RuntimeSigilFailure, WorldRelation,
};
use crate::path::git::{BadPointer, Pointer, discover_git_dir, work_tree_chain};
use crate::path::tree::read_text;
use crate::path::{
    Abbrev, AbsolutePathRefusal, Base, CwdPath, EntryName, GrantSpelling, LeafMode, PathRules,
    RealPath, Trace, XdgKind, classify_subpath, grant_eligibility, resolve_xdg_in, shown,
    walk_lenient, windows_components,
};
use crate::site::{Silent, site};
use crate::text::code;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use strum::VariantArray;

pub(crate) fn grant_error(cause: GrantFailure) -> Error {
    Error::invalid("grant", InvalidCause::Grant(cause))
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

    pub fn tag(self) -> &'static str {
        match self {
            Self::Absolute => "absolute",
            Self::Cwd => "cwd",
            Self::Home => "home",
            Self::Tempdir => "tempdir",
            Self::Scratch => "scratch",
            Self::Gitdir => "gitdir",
            Self::Xdg(XdgKind::Config) => "xdg-config",
            Self::Xdg(XdgKind::Data) => "xdg-data",
            Self::Xdg(XdgKind::Cache) => "xdg-cache",
            Self::Xdg(XdgKind::State) => "xdg-state",
            Self::Xdg(XdgKind::Bin) => "xdg-bin",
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
        Self::all().map(|a| a.tag().to_owned()).collect()
    }
}

impl Datum for PathBase {
    fn encode(self) -> FOValue {
        tag(self.tag(), None)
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
        tag(self.base.tag(), Some(self.payload.encode()))
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = PathBase::tags();
        let (label, carried) = tagged(v, &tags)?;
        let base = PathBase::of_tag(label).ok_or_else(|| unknown_tag(label, &tags))?;
        payload(label, carried).map(|path: String| base.path(path))
    }
}

/// The `absolute` place a frozen spelling decodes back from.
impl From<&GrantSpelling> for WrittenPath {
    fn from(written: &GrantSpelling) -> Self {
        PathBase::Absolute.path(written.slashed().into_owned())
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
        Pointer::ByLink(target, link) => GitPointerFailure::ByLink {
            target: shown(target),
            link: link.to_string(),
        },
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
    /// What git discovery may read.
    reads: ReadRegion,
    /// What the grants around this one let be written.
    above: FsRules,
    /// Where programs that this grant does not confine may have moved a link.
    moved: Vec<RealPath>,
}

impl GrantResolver {
    /// A resolver that no grant governs.
    pub fn at(env: EnvVars, cwd: CwdPath) -> Self {
        Self {
            env,
            cwd,
            scratch: None,
            reads: site!(Silent::GitDiscoveryRead, Ungoverned::region()),
            above: any(),
            moved: vec![],
        }
    }

    /// This resolver, reading only what `reads` admits.
    #[must_use]
    pub(crate) fn reading(self, reads: ReadRegion) -> Self {
        Self { reads, ..self }
    }

    /// An earlier run may have written the working folder, whatever this grant
    /// says of it.
    ///
    /// # Errors
    /// A working folder whose walk fails.
    pub fn with_cwd_rewritable(self) -> Result<Self, Error> {
        let cwd = position(self.cwd.as_path())?;
        Ok(self.with_rewritable(Some(cwd)))
    }

    /// This resolver, where an agent may have written `folder`.
    ///
    /// # Errors
    /// A folder whose walk fails.
    pub fn with_folder_rewritable(self, folder: &Path) -> Result<Self, Error> {
        let folder = position(folder)?;
        Ok(self.with_rewritable(Some(folder)))
    }

    /// Programs that this grant does not confine may have written `places`.
    #[must_use]
    pub(crate) fn with_rewritable(mut self, places: impl IntoIterator<Item = RealPath>) -> Self {
        self.moved.extend(places);
        self
    }

    /// What programs may rewrite, where a grant lets its own write `files`: that adds nothing
    /// where writing is unrestricted, as no folder is then safer.
    pub(crate) fn rewritable(&self, files: &FsLayer) -> Rewritable {
        let written = || files.allows(FsOp::Write);
        let named: Vec<_> = written().filter_map(FsAllow::real).cloned().collect();
        let led = |at: &GrantPath<Extent>| replaceable(&at.real.passed, &named).is_some();
        let mut by_any = self.moved.clone();
        if !written().any(|at| at.real().is_none() && !at.stated().is_some_and(led)) {
            by_any.extend(named);
        }
        let own = self.above.clone().meet(files.table(FsOp::Write));
        let by_own = places(&own).unwrap_or_else(|| by_any.clone());
        Rewritable { by_any, by_own }
    }

    /// This resolver, for a grant inside those of `stack`.
    #[must_use]
    pub fn under(&self, stack: &GrantStack) -> Self {
        self.within(stack, stack.len())
    }

    /// [`under`](Self::under) `stack`, where programs have run since its first `ceiling` grants:
    /// what they could write before a later one took it away, they may have moved.
    pub(crate) fn within(&self, stack: &GrantStack, ceiling: usize) -> Self {
        let (mut resolver, mut writes) = (self.clone(), any());
        for (depth, peers) in (1..).zip(stack.chains().flatten()) {
            let tables = peers.iter().map(|layer| layer.files.table(FsOp::Write));
            writes = tables.fold(writes, Meet::meet);
            if depth >= ceiling {
                resolver.moved.extend(places(&writes).unwrap_or_default());
            }
        }
        resolver.above = resolver.above.meet(writes);
        resolver
    }

    /// This resolver for what the host states, such as a named profile: over the machine's
    /// environment alone, whatever a session or a `within` lays over it, and led by no link in the
    /// folder where it stands.
    ///
    /// # Errors
    /// A working folder whose walk fails.
    pub fn for_host(&self) -> Result<Self, Error> {
        Self {
            env: EnvVars::new(),
            ..self.clone()
        }
        .with_cwd_rewritable()
    }

    /// Resolve `grants`, each after its prefix in errors, that will hold together. One that writes
    /// `any` file writes what the others let it, so it comes after them.
    ///
    /// # Errors
    /// As [`Grant::resolve`].
    pub fn peers(&self, mut grants: Vec<(String, Grant)>) -> Result<Vec<Layer>, Error> {
        let silent = |grant: &Grant| {
            (grant.filled().allow.write).is_some_and(|write| write.contains(&Item::Any))
        };
        grants.sort_by_key(|(_, grant)| silent(grant));
        let mut others = GrantStack::default();
        (grants.iter())
            .map(|(prefix, grant)| {
                if silent(grant) {
                    return grant.resolve(prefix, &self.under(&others));
                }
                let layer = grant.resolve(prefix, self)?;
                others.push(layer.clone());
                Ok(layer)
            })
            .collect()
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
    pub fn resolve_path(&self, path: &WrittenPath) -> Result<Option<GrantSpelling>, Error> {
        Ok(self.walked::<Trace>(path)?.map(|placed| placed.written()))
    }

    /// Resolve and walk a path, retaining the evidence required by its polarity.
    ///
    /// # Errors
    /// An invalid payload, base, or walk.
    pub(crate) fn walked<W: Polar>(&self, path: &WrittenPath) -> Result<Option<Placed<W>>, Error> {
        let sub = || subpath(path.base, &path.payload);
        let spelling = match path.base {
            PathBase::Absolute => return Placed::absolute(&path.payload),
            PathBase::Cwd => join_sub(self.cwd.as_path(), sub()?)?,
            PathBase::Tempdir => join_sub(self.env.temp_dir(), sub()?)?,
            PathBase::Scratch => {
                let sub = sub()?;
                join_sub(self.scratch().ok_or_else(scratch_unknown)?, sub)?
            }
            PathBase::Gitdir => {
                let sub = sub()?;
                let Some(base) = self.git_dir::<W>()? else {
                    return Ok(None);
                };
                let GrantPath { written, real } = GrantPath::<W>::walked(join_sub(base, sub)?)?;
                let route = self.git_route(real.followed().real())?;
                let real = real.chosen_by(&route);
                return Ok(Some(Placed::Walked(GrantPath { written, real })));
            }
            PathBase::Home => {
                let sub = sub()?;
                join_sub(self.home().ok_or_else(home_unknown)?, sub)?
            }
            PathBase::Xdg(kind) => return self.xdg::<W>(kind, sub()?).map(Some),
        };
        GrantPath::<W>::walked(anchored(path.base, spelling)?)
            .map(Placed::Walked)
            .map(Some)
    }

    /// Every `.git` that led to `target`, and what a link there passed: each
    /// looked for from `cwd` upwards, but in a folder that holds `target`.
    fn git_route(&self, target: &RealPath) -> Result<Vec<RealPath>, Error> {
        let git = EntryName::parse(".git".as_ref()).expect("a plain name");
        let mut route = vec![];
        for above in work_tree_chain(self.cwd.as_path()) {
            let folder = position(above)?;
            if !folder.contains(target) {
                route.extend_from_slice(followed(above.join(".git"))?.passed());
                route.push(folder.child(&git));
            }
        }
        Ok(route)
    }

    /// The git directory of the repository `cwd` is in, else `cwd`. A run's scratch is
    /// nobody's working tree: from within it, only a git directory that itself
    /// lies within it is found.
    ///
    /// Where the grants around this one withhold what says where it is, an allowance names
    /// nothing (`None`), which is never more than the meet, and an exclusion is refused.
    fn git_dir<W: Polar>(&self) -> Result<Option<PathBuf>, Error> {
        let cwd = self.cwd.as_path();
        let found = discover_git_dir(cwd, |p| read_text(&self.reads, p));
        if let Some(scratch) = self.scratch() {
            let scratch = position(scratch)?;
            if scratch.contains(&position(cwd)?) {
                // A pointer that names no git directory finds none here, and refuses nothing.
                return Ok(Some(match found {
                    Ok(Some(dir)) if scratch.contains(&position(&dir)?) => dir,
                    _ => cwd.to_path_buf(),
                }));
            }
        }
        match found {
            Ok(dir) => Ok(Some(dir.unwrap_or_else(|| cwd.to_path_buf()))),
            Err(BadPointer {
                why: Pointer::Unreadable(why),
                ..
            }) if !W::HOLDS_UNSEEN && self.reads.refuses(&why) => Ok(None),
            Err(bad) => Err(bad_pointer(bad)),
        }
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
        let resolved =
            GrantPath::<W>::walked(anchored(PathBase::Xdg(kind), join_sub(base, sub)?)?)?;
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
        let written = GrantSpelling::new(spelled);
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
pub(crate) fn anchored(base: PathBase, spelling: GrantSpelling) -> Result<GrantSpelling, Error> {
    if spelling.is_absolute() {
        return Ok(spelling);
    }
    Err(grant_error(GrantFailure::RelativeBase {
        base,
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

/// Classify both grant payloads and host paths before folding their spellings.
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
fn subpath(base: PathBase, s: &str) -> Result<&str, Error> {
    if let Some(err) = runtime_prefix(s) {
        return Err(err);
    }
    classify_subpath(s).map(|()| s).map_err(|cause| {
        grant_error(GrantFailure::Subpath {
            base,
            raw: s.into(),
            cause,
        })
    })
}

fn runtime_prefix(s: &str) -> Option<Error> {
    let failure = match Abbrev::parse_for(s, PathRules::Windows) {
        Some(Abbrev { base, suffix }) => {
            let suffix = suffix.unwrap_or_default();
            match base {
                Base::Home => RuntimeSigilFailure::Tilde(suffix),
                Base::Xdg(kind) => RuntimeSigilFailure::Xdg { kind, suffix },
            }
        }
        None if s.starts_with("xdg:") => RuntimeSigilFailure::UnknownXdg(s.into()),
        None => return None,
    };
    Some(grant_error(GrantFailure::RuntimeSigil(failure)))
}

fn home_unknown() -> Error {
    grant_error(GrantFailure::MissingBase(MissingGrantBase::Home))
}

fn scratch_unknown() -> Error {
    grant_error(GrantFailure::MissingBase(MissingGrantBase::Scratch))
}

/// Where `path` lies once its links are followed.
pub(crate) fn position(path: impl AsRef<Path>) -> Result<RealPath, Error> {
    followed(path).map(|trace| trace.real().clone())
}

fn followed(path: impl AsRef<Path>) -> Result<Trace, Error> {
    let written = spelling(path)?;
    walk_lenient(&written.lexical(), LeafMode::Follow).map_err(|e| unwalkable(&written, &e))
}

fn join_sub(base: impl AsRef<Path>, sub: &str) -> Result<GrantSpelling, Error> {
    spelling(base.as_ref().join(sub))
}

pub(super) fn spelling(path: impl AsRef<Path>) -> Result<GrantSpelling, Error> {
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
    #[cfg(windows)]
    use crate::host::test_support::with_var;
    use crate::host::test_support::with_vars_cleared;
    use crate::path::Excluded;
    use crate::test_helper::absolute;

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

    fn xdg(kind: XdgKind, s: &str) -> WrittenPath {
        PathBase::Xdg(kind).path(s)
    }

    fn refusal(path: &WrittenPath, resolver: &GrantResolver) -> String {
        resolver.resolve_path(path).unwrap_err().describe()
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

    #[test]
    fn a_cwd_in_scratch_finds_only_a_git_directory_within_it() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = tmp.path().join("scratch");
        let inner = scratch.join("repo");
        std::fs::create_dir_all(tmp.path().join(".git")).unwrap();
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        let gitdir = |cwd: &Path| {
            let cwd = CwdPath::new(cwd.to_path_buf()).unwrap();
            GrantResolver::at(EnvVars::new(), cwd)
                .with_scratch(Some(scratch.to_str().unwrap()))
                .resolve_path(&PathBase::Gitdir.path("."))
                .unwrap()
                .map(GrantSpelling::into_string)
        };
        let spelled = |path: &Path| Some(spelling(path).unwrap().into_string());
        assert_eq!(gitdir(&scratch), spelled(&scratch));
        assert_eq!(gitdir(&inner), spelled(&inner.join(".git")));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join(".git"), scratch.join(".git")).unwrap();
            assert_eq!(gitdir(&scratch), spelled(&scratch));
        }
    }

    /// Classify grant roots before folding, under POSIX and Windows rules.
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

    /// Relative entries are skipped, and one that names the world refuses the
    /// whole selector.
    #[cfg(unix)]
    #[test]
    fn a_path_selector_keeps_its_absolute_entries_and_refuses_the_world() {
        let select = |home: Option<&str>, path: &str| {
            let home = home.map(|home| Home::of(home).unwrap());
            path_dirs_in::<Trace>(OsStr::new(path), home.as_ref())
        };
        for (home, path, want) in [
            (None, "/usr/bin:/h", ["/usr/bin", "/h"]),
            (
                Some("/h"),
                "/usr/bin:/h/bin:relative",
                ["/usr/bin", "/h/bin"],
            ),
        ] {
            let dirs = select(home, path).unwrap();
            let dirs: Vec<_> = dirs.iter().map(|d| d.written.as_str()).collect();
            assert_eq!(dirs, want);
        }
        for (home, entry, relation) in [
            (None, "/", WorldRelation::Root),
            (Some("/h"), "/", WorldRelation::Root),
            (Some("/h"), "/h", WorldRelation::Home),
            (Some("/home/a"), "/home", WorldRelation::AncestorOfHome),
        ] {
            let refused = select(home, &format!("/usr/bin:{entry}")).unwrap_err();
            let failure = GrantFailure::WorldSelector {
                selector: Selector::Path,
                requested: entry.into(),
                relation,
            };
            assert_eq!(refused.reason, grant_error(failure).reason);
            assert_eq!(refused.context(), Some(&*format!("PATH holds {entry}")));
            assert_eq!(refused.hints(), [Box::from("Is PATH set correctly?")]);
        }
        let none = select(None, "relative").unwrap_err();
        assert_eq!(
            none.reason,
            grant_error(GrantFailure::EmptyPathSelector).reason
        );
    }

    /// An XDG path is judged by where it resolves, as the home is; the overlay
    /// names its base.
    #[cfg(unix)]
    #[test]
    fn an_xdg_path_resolves_within_the_home() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let tree = crate::test_helper::Tree::lay(tmp.path(), ["/h/data/"]);
        symlink(tree.path("/h"), tree.path("/home-link")).unwrap();
        symlink("/etc", tree.path("/h/etc-link")).unwrap();
        let resolve = |home, base: &str, sub| {
            let pairs = [("HOME", tree.at(home)), ("XDG_DATA_HOME", tree.at(base))];
            let resolver = GrantResolver::at(EnvVars::from_pairs(pairs).unwrap(), cwd_at("/cwd"));
            resolver.resolve_path(&xdg(XdgKind::Data, sub))
        };
        for (home, base) in [("/h", "/h/data"), ("/home-link", "/h/data")] {
            let probe = resolve(home, base, "probe").unwrap().unwrap();
            assert_eq!(probe.as_str(), tree.at("/h/data/probe"));
        }
        for (base, sub) in [("/h/data", "../../etc"), ("/h/etc-link", "."), ("/", "x")] {
            let refused = resolve("/h", base, sub).unwrap_err().plain();
            assert!(refused.contains("outside HOME"), "{refused}");
            assert!(refused.contains("XDG_DATA_HOME"), "{refused}");
            let lands = base == "/h/etc-link";
            assert!(
                !lands || refused.contains("/etc"),
                "where it lands: {refused}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn cwd_dot_dot_leaves_the_working_directory() {
        let paths = resolved_paths(&[cwd("../x")], &resolver_at("/h", "/work/proj"));
        assert_eq!(paths.unwrap(), ["/work/x"]);
    }

    /// The prefixes of run time are read under Windows rules on every host, so
    /// a backslash ends an `xdg:` name and follows a `~` as a `/` does.
    #[test]
    fn a_written_path_is_refused_with_what_to_write_instead() {
        for (path, needles) in [
            (PathBase::Scratch.path("."), &["no scratch directory"][..]),
            (absolute("//"), &["server and a share"]),
            (absolute(r"\??\C:\x"), &["NT object-manager path"]),
            (cwd(r"\??\C:\x"), &["NT object-manager path"]),
            (absolute("~/x"), &["`home x"]),
            (cwd("~/x"), &["`home x"]),
            (cwd(r"~\x"), &["`home x"]),
            (PathBase::Home.path("~"), &["`home ."]),
            (absolute("xdg:config/x"), &["`xdg-config x"]),
            (cwd("xdg:config/x"), &["`xdg-config x"]),
            (cwd(r"xdg:config\x"), &["`xdg-config x"]),
            (cwd("xdg:cofnig/x"), &["xdg:cofnig", "xdg-config"]),
        ] {
            let refused = refusal(&path, &resolver_at("/h", "/cwd"));
            assert!(!refused.contains("names no drive"), "{path:?}: {refused}");
            for needle in needles {
                assert!(refused.contains(needle), "{path:?}: {needle}: {refused}");
            }
        }
        let relative_home = refusal(&PathBase::Home.path("x"), &resolver_at("rel", "/cwd"));
        assert!(relative_home.contains("relative"), "{relative_home}");
    }

    /// No home is a configuration error, whether it arrives as the absence
    /// the readers report or as the empty binding `HOME=` gives.
    #[test]
    fn a_home_relative_path_without_a_home_is_refused() {
        with_vars_cleared(&["HOME", "USERPROFILE", "XDG_CONFIG_HOME"], || {
            for env in [EnvVars::new(), EnvVars::from_pairs([("HOME", "")]).unwrap()] {
                let resolver = GrantResolver::at(env, cwd_at("/cwd"));
                for path in [PathBase::Home.path("x"), xdg(XdgKind::Config, "git")] {
                    let refused = refusal(&path, &resolver);
                    assert!(refused.contains("HOME is unset"), "{path:?}: {refused}");
                }
            }
        });
    }

    /// Classified before any fold: a foreign spelling is the dead grant, which
    /// loads and names no path, though host rules would fold it to `/`.
    #[test]
    fn a_foreign_absolute_spelling_is_dead_on_this_host() {
        let foreign: &[&str] = if cfg!(windows) {
            &["/x"]
        } else {
            &[r"C:\x", "//?/C:/..", "//?/C:/../..", r"\\?\C:\..\.."]
        };
        let resolver = resolver_at("/h", "/w");
        for raw in foreign {
            assert!(
                matches!(resolver.walked::<Trace>(&absolute(raw)), Ok(None)),
                "{raw}"
            );
            assert!(
                matches!(resolver.walked::<Excluded>(&absolute(raw)), Ok(None)),
                "{raw}"
            );
            // A path the host holds has no other platform.
            assert!(host_absolute(Path::new(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_spelling_that_folds_to_the_root_is_the_root() {
        let spellings: &[&str] = if cfg!(windows) {
            &["/"]
        } else {
            &["/", "/..", "/./"]
        };
        let resolver = resolver_at("/h", "/w");
        for raw in spellings {
            let root = resolver.walked::<Trace>(&absolute(raw)).unwrap().unwrap();
            assert_eq!(root.grant().unwrap().real, Extent::default(), "{raw}");
            let excluded = resolver
                .walked::<Excluded>(&absolute(raw))
                .unwrap()
                .unwrap();
            let refused = excluded.grant().unwrap_err();
            assert!(refused.describe().contains("filesystem root"), "{refused}");
        }
    }
}
