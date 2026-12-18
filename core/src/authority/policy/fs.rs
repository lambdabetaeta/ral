//! The fs dimension: a rules table per op, as [`super::exec`] holds the exec
//! dimension.
//!
//! Both readers of fs authority consume it: the in-process guard
//! (`crate::authority::guard`) judges an access by the table, the OS projection
//! (`crate::authority::sandbox::SandboxProjection`) renders its live allows and its
//! denies.  Agreement
//! between guard and sandbox profile is then structural, one fold per op
//! and two consumers, rather than a property two independent folds have to be
//! tested into.
//!
//! A restricted read region is the layers' meet joined with the [`Baseline`]:
//! the platform's fixed read-only system paths any program needs to start.
//! No layer's `read` narrows it; only a `deny` removes a baseline path.  Writing
//! reads, and running reads: each layer reads its own write prefixes and the
//! run places of the exec meet over it and the layers beneath it.
//!
//! A layer is resolved where it is decoded: an allowance holds the position
//! its spelling walked to, an exclusion the objects its walk held.  The guard
//! folds the layers afresh on every check; the projection folds once, at
//! spawn, because that is when the OS profile is written.

use super::exec::ExecRules;
use super::lattice::{Extent, GrantPath};
use super::table::{Allows, Denies, Table, Withheld, rehold_each};
use super::{GrantLayer, GrantStack, Join, Meet};
use crate::authority::grant::freeze::Place;
use crate::authority::grant::value::FsTable;
use crate::path::{
    Depth, DirEntry, Excluded, FrozenPath, Handle, LexicalPath, MatchedBy, ObjectId, Op, Reading,
    RealPath, Subject, Trace, Writing, failure_trace,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::marker::PhantomData;
use strum::IntoStaticStr;

/// Which fs table a check consults.  The order is load-bearing: `Write`
/// grants `Read` too, and [`FsLayer`] keeps each prefix at its greatest op.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum FsOp {
    Read,
    Write,
}

/// An fs judgment's say-so for the op `O`, which [`Handle::judged`] asks for.  Its
/// field is private to this module, so only the judging functions make one, and they are
/// the constructions to audit: [`GrantStack::judge`], [`ReadRegion::judge`]
/// and [`Ungoverned`]'s two, its write side crate-private.  `pub` only to stand
/// in that public signature: this module is private.
pub struct Verdict<O: Op>(PhantomData<O>);

/// An allowance of an fs table: a prefix as the author wrote it and resolved,
/// or a place exec runs.  Both are positions, so a place reads as a prefix
/// whether exec runs it as a file or a directory, and containment is
/// transitive across every pair.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FsAllow {
    Prefix(GrantPath<Extent>),
    RunPlace(RealPath),
}

/// An exclusion of an fs table: a spelling and the objects its walk held.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FsDeny(pub(crate) GrantPath<Excluded>);

impl std::fmt::Display for FsDeny {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.written.shown())
    }
}

/// Fs evidence over one op: an exclusion beating every allowance.  Only the
/// read table holds a place.
pub(crate) type FsRules = Table<FsAllow, FsDeny>;

/// A layer's fs opinion: each allowed prefix at its highest op (`Read < Write`,
/// so writing implies reading) against one shared set of exclusions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FsLayer {
    allows: BTreeMap<GrantPath<Extent>, FsOp>,
    denies: BTreeSet<FsDeny>,
}

impl FsLayer {
    /// Resolve `read`, `write` and `deny` into one layer; a prefix in both
    /// `read` and `write` collapses to `Write`.
    pub(crate) fn new(
        read: impl IntoIterator<Item = GrantPath<Extent>>,
        write: impl IntoIterator<Item = GrantPath<Extent>>,
        deny: impl IntoIterator<Item = GrantPath<Excluded>>,
    ) -> Self {
        let mut allows: BTreeMap<_, _> = read.into_iter().map(|p| (p, FsOp::Read)).collect();
        allows.extend(write.into_iter().map(|p| (p, FsOp::Write)));
        Self {
            allows,
            denies: deny.into_iter().map(FsDeny).collect(),
        }
    }

    /// Take hold again of every exclusion's objects.
    pub(super) fn rehold(&mut self) {
        rehold_each(&mut self.denies, FsDeny::rehold);
    }

    /// Prefixes granted for `op`: `Write` entries are also granted for `Read`.
    pub(crate) fn allows(&self, op: FsOp) -> impl Iterator<Item = &GrantPath<Extent>> {
        self.allows
            .iter()
            .filter_map(move |(prefix, &granted)| (granted >= op).then_some(prefix))
    }

    /// Prefixes whose greatest granted op is `op`.
    fn only(&self, op: FsOp) -> impl Iterator<Item = &GrantPath<Extent>> {
        self.allows
            .iter()
            .filter_map(move |(prefix, &granted)| (granted == op).then_some(prefix))
    }

    /// The layer as it crosses the wire, borrowed.
    pub(super) fn wire(&self) -> FsWire<&GrantPath<Extent>, &GrantPath<Excluded>> {
        FsWire {
            read: self.only(FsOp::Read).collect(),
            write: self.only(FsOp::Write).collect(),
            denies: self.denies.iter().map(FsDeny::grant).collect(),
        }
    }

    fn table(&self, op: FsOp) -> FsRules {
        FsRules::new(
            self.allows(op).cloned().map(FsAllow::Prefix),
            self.denies.iter().cloned(),
        )
    }

    /// The lists a grant writes, resolved: what it reads beyond what it
    /// writes, what it writes, and what it excludes.
    pub(super) fn written(&self) -> FsTable {
        fn places<'a>(written: impl IntoIterator<Item = &'a FrozenPath>) -> Vec<Place> {
            written.into_iter().map(Place::from).collect()
        }
        let read: BTreeSet<_> = self.only(FsOp::Read).map(|p| &p.written).collect();
        let write: BTreeSet<_> = self.only(FsOp::Write).map(|p| &p.written).collect();
        let denies: BTreeSet<_> = self.denies.iter().map(|d| &d.0.written).collect();
        // A joined fragment may resolve a spelling elsewhere, so one can be in both.
        FsTable {
            read: places(read.difference(&write).copied()),
            write: places(write),
            deny: places(denies),
        }
    }
}

/// An fs layer on the wire: the prefixes it only reads, those it writes, and
/// its exclusions, each in the form `P` or `D` its encoder holds them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FsWire<P, D> {
    pub(super) read: Vec<P>,
    pub(super) write: Vec<P>,
    pub(super) denies: Vec<D>,
}

impl Join for FsLayer {
    fn join(mut self, other: Self) -> Self {
        for (prefix, op) in other.allows {
            self.allows
                .entry(prefix)
                .and_modify(|held| *held = (*held).max(op))
                .or_insert(op);
        }
        self.denies.extend(other.denies);
        self
    }
}

impl super::Axis for FsLayer {
    /// A fragment of exclusions, over the omitted `t`: everywhere, less them.
    fn join_top(mut self) -> Option<Self> {
        if self.denies.is_empty() {
            return None;
        }
        self.allows.insert(GrantPath::everywhere(), FsOp::Write);
        Some(self)
    }

    /// Writing reads, so writing everywhere reads everywhere too; everywhere
    /// is what a spelling that walked to the root also is.
    fn is_top(&self) -> bool {
        self.denies.is_empty()
            && self
                .allows
                .iter()
                .any(|(p, &op)| op == FsOp::Write && p.real == Extent::Everywhere)
    }
}

impl FsAllow {
    /// The position this allowance holds from; `None` for everywhere.
    pub(crate) fn real(&self) -> Option<&RealPath> {
        match self {
            Self::Prefix(prefix) => prefix.real.real(),
            Self::RunPlace(place) => Some(place),
        }
    }
}

impl FsDeny {
    /// The exclusion as the walk made it: its spelling and the objects it held.
    pub(crate) fn grant(&self) -> &GrantPath<Excluded> {
        &self.0
    }

    fn rehold(&mut self) {
        self.0.real.rehold();
    }
}

/// `Everywhere` contains every subject, which only an allowance that holds
/// everywhere does; a position contains what it is the prefix of, and never
/// everywhere.
impl Allows for FsAllow {
    type Subject<'a> = Subject<'a>;

    fn contains(&self, subject: Subject<'_>) -> bool {
        match self {
            Self::Prefix(prefix) => prefix.real.contains(subject),
            Self::RunPlace(place) => subject.beneath(place),
        }
    }

    fn own(&self) -> Subject<'_> {
        match self {
            Self::Prefix(GrantPath {
                real: Extent::Under { position, .. },
                ..
            })
            | Self::RunPlace(position) => Subject::Position(position),
            Self::Prefix(GrantPath {
                real: Extent::Everywhere,
                ..
            }) => Subject::Everywhere,
        }
    }
}

impl Denies<FsAllow> for FsDeny {
    fn matches(&self, subject: Subject<'_>) -> Option<MatchedBy> {
        self.0.real.matches(subject, Depth::Within)
    }
}

/// Host system reads and boot-image protection, outside the grant stack.
///
/// The image a bundled tool reads and pinned objects no write may alter.
/// Constructed once per runtime; never carried by a grant or over the wire.
/// Grant construction resolves the system reads; `authority.rs` attaches sandbox boot pins.
#[derive(Clone, Debug, Default)]
pub struct Baseline {
    reads: Vec<FsAllow>,
    image: Option<&'static Trace>,
    protected: Vec<(ObjectId, crate::fact::PinnedBinary)>,
}

impl FromIterator<FsAllow> for Baseline {
    fn from_iter<I: IntoIterator<Item = FsAllow>>(allows: I) -> Self {
        Self {
            reads: allows.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl Baseline {
    pub(crate) fn with_images(
        mut self,
        image: Option<&'static Trace>,
        protected: Vec<(ObjectId, crate::fact::PinnedBinary)>,
    ) -> Self {
        self.image = image;
        self.protected = protected;
        self
    }

    pub(crate) fn image(&self) -> Option<&Trace> {
        self.image
    }

    fn protected(&self, id: ObjectId) -> Option<crate::fact::PinnedBinary> {
        self.protected
            .iter()
            .find_map(|&(held, name)| (held == id).then_some(name))
    }

    pub(crate) fn allows(&self) -> impl Iterator<Item = &FsAllow> {
        self.reads.iter()
    }
}

fn chain_region(chain: &[GrantLayer], op: FsOp) -> Option<FsRules> {
    let last = chain.iter().rposition(|l| l.fs().is_some())?;
    chain[..=last]
        .iter()
        .scan(None::<ExecRules>, |run, layer| {
            if let Some(exec) = layer.exec().cloned() {
                *run = Some(match run.take() {
                    Some(held) => held.meet(exec),
                    None => exec,
                });
            }
            Some(layer.fs().map(|fs| {
                let table = fs.table(op);
                match op {
                    FsOp::Read => {
                        table.join(Table::new(run.iter().flat_map(ExecRules::places), []))
                    }
                    FsOp::Write => table,
                }
            }))
        })
        .flatten()
        .reduce(Meet::meet)
}

/// The stack's table for `op`: each lexical chain's `fs` region (pairing each
/// opining `fs` layer with the running `exec` meet within that chain), met
/// across independent chains, and for `Read` joined with the [`Baseline`],
/// which only an exclusion removes.  `None` exactly when no layer held an `fs`
/// opinion, so the guard is unrestricted and the projection needs no fs rules;
/// a layer that opined and admitted nothing withholds support beyond the
/// baseline.
pub(crate) fn region(grants: &GrantStack, op: FsOp, baseline: &Baseline) -> Option<FsRules> {
    let met = grants
        .chains()
        .filter_map(|chain| chain_region(chain, op))
        .reduce(Meet::meet)?;
    Some(match op {
        FsOp::Read => met.join(Table::new(baseline.allows().cloned(), [])),
        FsOp::Write => met,
    })
}

/// The read region folded once, for a walk that judges many objects; `None`
/// where no layer held an fs opinion.
pub struct ReadRegion(Option<FsRules>);

/// The user's own authority: no grant governs these reads and writes.
///
/// A minting point beside [`GrantStack::judge`] and [`ReadRegion::judge`];
/// clippy bans its methods except at documented typed sites. Its read side is
/// public; its write side is crate-private, and [`crate::own`] is its one
/// caller.
pub struct Ungoverned;

impl Ungoverned {
    pub fn read<H: Handle>(h: H) -> H::As<Reading> {
        h.judged(Verdict(PhantomData))
    }

    pub fn region() -> ReadRegion {
        ReadRegion(None)
    }

    /// The write side of the user's own authority: the program's own
    /// directories, the files the user writes at its places, and the one new
    /// file a user names. [`crate::own`] is the one caller, with a typed site
    /// documenting why no grant governs it.
    pub(crate) fn write<H: Handle>(h: H) -> H::As<Writing> {
        h.judged(Verdict(PhantomData))
    }
}

impl ReadRegion {
    fn withheld(&self, s: Subject<'_>) -> Result<(), Withheld<FsDeny>> {
        self.0.as_ref().map_or(Ok(()), |region| region.admits(s))
    }

    /// Judge `h` for reading.
    ///
    /// # Errors
    /// What withholds it.
    pub(crate) fn judge<H: Handle>(&self, h: H) -> Result<H::As<Reading>, Withheld<FsDeny>> {
        self.withheld(Subject::Access(h.trace()))?;
        Ok(h.judged(Verdict(PhantomData)))
    }

    /// A listing entry, judged by what the listing saw of it; one it did not
    /// see by its position alone.  Takes the entry, not a position, so no
    /// caller can judge an object it holds by position alone.
    pub fn admits(&self, e: &DirEntry<'_>) -> bool {
        match e.listed() {
            Some(listed) => self.withheld(Subject::Listed(&listed)),
            None => self.withheld(Subject::Position(&e.real())),
        }
        .is_ok()
    }
}

/// Why a judgment refused.  `Guarded` is the pinned-binary veto: a write onto
/// ral's own image or bwrap's, refused before the stack is consulted and
/// under an unrestricted stack too; `Withheld` is the stack's.
#[derive(Debug)]
pub enum Refused {
    Guarded(crate::fact::PinnedBinary),
    Withheld(Withheld<FsDeny>),
}

/// Why a [`GrantStack::locate`] gave no handle: the walk failed, or the stack
/// refused what it found or, where the walk failed, the name.
#[derive(Debug)]
pub enum LocateError {
    Io(io::Error),
    Refused(Refused),
}

impl GrantStack {
    /// The read judgment: may the access `trace` be read?
    pub(crate) fn read(&self, baseline: &Baseline, trace: &Trace) -> Result<(), Withheld<FsDeny>> {
        self.read_region(baseline).withheld(Subject::Access(trace))
    }

    /// The read region, folded now.
    pub fn read_region(&self, baseline: &Baseline) -> ReadRegion {
        ReadRegion(region(self, FsOp::Read, baseline))
    }

    /// The decision on `op` for the access `trace`: under `Write`, first the
    /// pinned-binary veto, before the stack, since an empty stack is exactly
    /// the case it must catch; then the fold for `op`.  The exclusions it
    /// decides against are the ones their walks held; the sandbox's
    /// projection folds the same tables once, at spawn.
    ///
    /// # Errors
    /// [`Refused`], the veto's or the stack's.
    pub(crate) fn refusal_fs(
        &self,
        baseline: &Baseline,
        op: FsOp,
        trace: &Trace,
    ) -> Result<(), Refused> {
        let withheld = match op {
            FsOp::Write => {
                if let Some(pinned) = trace.leaf_id().and_then(|id| baseline.protected(id)) {
                    return Err(Refused::Guarded(pinned));
                }
                self.write(baseline, trace)
            }
            FsOp::Read => self.read(baseline, trace),
        };
        withheld.map_err(Refused::Withheld)
    }

    /// [`refusal_fs`](Self::refusal_fs) as a plain bool, for a caller with
    /// nothing to audit through or a side read it may forgo.
    pub fn admits_fs(&self, baseline: &Baseline, op: FsOp, trace: &Trace) -> bool {
        self.refusal_fs(baseline, op, trace).is_ok()
    }

    /// Judge `h` for `O`: [`refusal_fs`](Self::refusal_fs), then, admitted,
    /// the handle vouched for.  One of the two places the stack's evidence
    /// becomes authority, with [`ReadRegion::judge`].
    ///
    /// # Errors
    /// [`Refused`], the veto's or the stack's.
    pub fn judge<O: Op, H: Handle>(&self, baseline: &Baseline, h: H) -> Result<H::As<O>, Refused> {
        self.refusal_fs(baseline, O::FS, h.trace())?;
        Ok(h.judged(Verdict(PhantomData)))
    }

    /// `rp` walked to an `H`, its failure [judged](Self::judge_failure)
    /// before it is told, then [`judge`](Self::judge).  `Shell::locate` adds
    /// the device-name refusal and the audit.
    ///
    /// # Errors
    /// [`LocateError`], keeping the walk's failure apart from the judgment's.
    pub fn locate<O: Op, H: Handle>(
        &self,
        baseline: &Baseline,
        rp: &LexicalPath,
    ) -> Result<H::As<O>, LocateError> {
        let held = H::walk(rp).or_else(|e| {
            self.judge_failure(baseline, O::FS, rp, &e)?;
            Err(LocateError::Io(e))
        })?;
        self.judge::<O, H>(baseline, held)
            .map_err(LocateError::Refused)
    }

    /// Judge a walk of `rp` that failed with `error`, at the link it looped
    /// at or else at the name walked leniently: a denied name that names
    /// nothing is still denied.  The direct discard device (with no `..`
    /// traversal) is exempt.
    ///
    /// # Errors
    /// The stack's refusal; the lenient walk's failure, where it ends no steps.
    pub(crate) fn judge_failure(
        &self,
        baseline: &Baseline,
        op: FsOp,
        rp: &LexicalPath,
        error: &io::Error,
    ) -> Result<(), LocateError> {
        if rp.is_direct_discard() {
            return Ok(());
        }
        let trace = failure_trace(rp, error).map_err(LocateError::Io)?;
        self.refusal_fs(baseline, op, &trace)
            .map_err(LocateError::Refused)
    }

    /// The write judgment: may the access `trace` be written?
    pub(crate) fn write(&self, baseline: &Baseline, trace: &Trace) -> Result<(), Withheld<FsDeny>> {
        region(self, FsOp::Write, baseline).map_or(Ok(()), |r| r.admits(Subject::Access(trace)))
    }

    /// Whether only an exclusion withholds the read of `trace`, which is all a
    /// bundled tool needs of ral's binary.
    pub(crate) fn read_not_excluded(
        &self,
        baseline: &Baseline,
        trace: &Trace,
    ) -> Result<(), Withheld<FsDeny>> {
        let withheld =
            region(self, FsOp::Read, baseline).and_then(|r| r.withheld(Subject::Access(trace)));
        match withheld {
            Some(excluded @ Withheld::Excluded { .. }) => Err(excluded),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::policy::{Capabilities, ExecDenial, ExecGrant, ExecKey, Program};
    use crate::authority::policy::{Evidence, FsPolicy};
    use crate::path::utf8;
    use crate::path::{Dir, FrozenPath, Located};
    use crate::test_helper::{Tree, core_runtime, layer, located, real, stack, trace};
    use std::path::{Path, PathBuf};

    /// A `/`-rooted fixture name as a spelling on this host: a name below a
    /// place nothing occupies, `/` itself the universal prefix.
    fn lit(s: &str) -> FrozenPath {
        match s {
            "/" => FrozenPath::root(),
            _ => FrozenPath::from_surface(&Tree::nowhere().at(s)),
        }
    }

    /// A Windows spelling taken exactly as written: the `cfg(windows)` tests
    /// below judge the host's own spellings, which no [`lit`] mapping may
    /// rewrite.
    #[cfg(windows)]
    fn native(s: &str) -> FrozenPath {
        FrozenPath::from_surface(s)
    }

    /// The access to `path`, a `/`-rooted fixture name, walked as it is: an
    /// absent path is its own lexical position.
    fn at(path: &str) -> Trace {
        trace(Tree::nowhere().path(path))
    }

    fn table(allows: &[FrozenPath], denies: &[FrozenPath]) -> FsRules {
        FsRules::new(
            (allows.iter().cloned()).map(|p| FsAllow::Prefix(GrantPath::<Trace>::walk(p).unwrap())),
            (denies.iter().cloned()).map(|p| FsDeny(GrantPath::<Excluded>::walk(p).unwrap())),
        )
    }

    fn live(region: &FsRules) -> Vec<FsAllow> {
        region.live().cloned().collect()
    }

    fn prefixes(paths: &[&str]) -> Vec<FsAllow> {
        (paths.iter())
            .map(|p| FsAllow::Prefix(GrantPath::<Trace>::walk(lit(p)).unwrap()))
            .collect()
    }

    fn permits(region: &FsRules, access: &Trace) -> bool {
        region.evidence(Subject::Access(access)).permits()
    }

    /// A tempdir and the real path of its root.
    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = real(tmp.path()).as_path().to_path_buf();
        (tmp, root)
    }

    /// The directory `name` of `root`, made.
    fn made(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `link`, a directory link to `target`.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }

    fn spelled(path: &Path) -> FrozenPath {
        FrozenPath::from_surface(utf8(path).unwrap())
    }

    #[test]
    fn the_meet_keeps_the_deeper_prefix_of_each_overlapping_pair() {
        let met = table(&[lit("/a"), lit("/b")], &[]).meet(table(&[lit("/a/x"), lit("/c")], &[]));
        assert_eq!(live(&met), prefixes(&["/a/x"]));
    }

    /// Security regression.  A grant that lexically nests under a shallower
    /// ceiling but resolves outside it through a symlink must not survive
    /// the meet: the survivor would reach the OS sandbox, where `bwrap
    /// --bind` follows the source symlink and Seatbelt matches lexically, so
    /// a spawned child could read the link's target.
    #[test]
    fn a_symlinked_grant_cannot_escape_a_shallower_ceiling() {
        let (_tmp, root) = tmp();
        let ceiling = made(&root, "a");
        let outside = made(&root, "x");
        let link = ceiling.join("link");
        link_dir(&outside, &link);
        let met = table(&[spelled(&ceiling)], &[]).meet(table(&[spelled(&link)], &[]));
        assert!(live(&met).is_empty(), "{met:?}");
    }

    /// the exclusion relation folds a spelling the allowance relation
    /// keeps apart, and a refusal by the fold names the exclusion.
    #[test]
    fn an_exclusion_holds_every_spelling_and_an_allowance_only_its_own() {
        let access = at("/d/secrets/f");
        let region = table(&[lit("/")], &[lit("/d/Secrets")]);
        assert!(!permits(&region, &access));
        assert!(permits(&region, &at("/d/other")));
        assert_eq!(
            region.withheld(Subject::Access(&access)),
            Some(Withheld::Excluded {
                scope: Box::new(FsDeny(
                    GrantPath::<Excluded>::walk(lit("/d/Secrets")).unwrap()
                )),
                matched_by: MatchedBy::FoldedName
            })
        );
        assert!(!permits(&table(&[lit("/d/Secrets")], &[]), &access));
    }

    /// the projection drops an allowance an exclusion holds in another
    /// spelling, and keeps one a narrower exclusion leaves standing.
    #[test]
    fn the_live_allows_are_those_no_exclusion_holds() {
        let region = table(
            &[lit("/d/secrets/f"), lit("/d/other"), lit("/e")],
            &[lit("/d/Secrets"), lit("/e/f")],
        );
        assert_eq!(live(&region), prefixes(&["/d/other", "/e"]));
    }

    /// A prefix is judged by where it resolves, whatever it spells.
    #[test]
    fn a_prefix_holds_by_its_resolved_form_not_its_surface() {
        let (_tmp, root) = tmp();
        let here = made(&root, "a");
        let elsewhere = made(&root, "elsewhere");
        let (leaves_here, leads_here) = (root.join("away"), root.join("link"));
        link_dir(&elsewhere, &leaves_here);
        link_dir(&here, &leads_here);
        let access = trace(here.join("file"));
        assert!(!permits(&table(&[spelled(&leaves_here)], &[]), &access));
        assert!(permits(&table(&[spelled(&leads_here)], &[]), &access));
    }

    /// The refusal cites an exclusion that holds the path, never one that does
    /// not, and the same one every time.
    #[test]
    fn the_witness_is_an_exclusion_that_holds_the_path() {
        let region = table(&[lit("/")], &[lit("/D"), lit("/D/Secrets"), lit("/E")]);
        let path = at("/d/secrets/f");
        let Some(Withheld::Excluded { scope, .. }) = region.withheld(Subject::Access(&path)) else {
            panic!("an exclusion holds the path");
        };
        assert_eq!(
            scope.matches(Subject::Access(&path)),
            Some(MatchedBy::FoldedName)
        );
        assert_eq!(
            region.withheld(Subject::Access(&path)),
            region.withheld(Subject::Access(&path))
        );
    }

    /// The empty table is the fail-closed meet: it supports nothing, and is
    /// not an exclusion.
    #[test]
    fn the_empty_table_supports_nothing() {
        let region = FsRules::default();
        let access = at("/a");
        assert_eq!(region.evidence(Subject::Access(&access)), Evidence::NEITHER);
        assert_eq!(
            region.withheld(Subject::Access(&access)),
            Some(Withheld::MissingAllowance)
        );
    }

    /// Regression: the ceiling holds every path without shrinking to a
    /// drive.  A resolver anchors a driveless path to a cwd, so the
    /// universal root once came back as the root of whichever drive the
    /// process ran from: a session launched from `D:` lost a `%TEMP%` on
    /// `C:`, the shape GitHub's Windows runners have.
    #[test]
    fn the_root_is_the_universal_prefix() {
        let root = GrantPath::<Trace>::walk(FrozenPath::root()).unwrap();
        assert_eq!(root.real, Extent::Everywhere);
        let region = table(&[FrozenPath::root()], &[]);
        // A drive spelling is a path only on Windows, and `D:` may not exist.
        let mut positions = vec![at("/etc/hosts").real().clone()];
        if cfg!(windows) {
            positions.extend(
                [r"C:\Users\someone\Temp\x", r"D:\a\repo\y"].map(RealPath::unwalked_for_test),
            );
        }
        for position in positions {
            assert!(
                region.evidence(Subject::Position(&position)).permits(),
                "{position}"
            );
        }
    }

    /// A system read the environment chose malformed refuses the baseline,
    /// and so the boot, naming the variable, its value and why, with what to
    /// change.
    #[test]
    fn a_malformed_system_read_refuses_construction_naming_it() {
        let value = if cfg!(windows) {
            r"\\\x\bin"
        } else {
            "///x/bin"
        };
        let pairs = [("HOMEBREW_PREFIX", value)];
        let Err(why) = Baseline::of_env(vars(&pairs), None) else {
            panic!("a malformed system read cannot be held");
        };
        let text = why.to_string();
        for part in [
            format!(
                "HOMEBREW_PREFIX is {}, which ral's read floor",
                crate::path::shown(value)
            ),
            "no well-formed UNC".to_owned(),
        ] {
            assert!(text.contains(&part), "{part}: {text}");
        }
        assert_eq!(
            why.hints().first().map(|h| &**h),
            Some("Set HOMEBREW_PREFIX to a well-formed absolute path, or unset it.")
        );
    }

    /// A baseline of the prefixes at `dirs`, each an existing directory.
    fn baseline_of(dirs: &[&Path]) -> Baseline {
        (dirs.iter())
            .map(|d| FsAllow::Prefix(GrantPath::<Trace>::walk(spelled(d)).unwrap()))
            .collect()
    }

    /// On Windows, through the baseline of a whole environment: no drive root
    /// named by a system variable stays, whatever the rows add.
    #[cfg(windows)]
    #[test]
    fn a_drive_root_in_a_windows_system_variable_is_no_system_reads() {
        let drive = r"C:\";
        let pairs = [
            ("SystemRoot", drive),
            ("ProgramFiles", drive),
            ("ProgramFiles(x86)", drive),
        ];
        let baseline = Baseline::of_env(vars(&pairs), None).unwrap();
        for allow in baseline.allows() {
            let FsAllow::Prefix(dir) = allow else {
                panic!("the baseline holds prefixes: {allow:?}");
            };
            let below_a_root = dir.real.real().is_some_and(|p| !p.is_root());
            assert!(below_a_root, "{dir:?}");
        }
    }

    /// An environment as the fixtures give it.
    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| (pairs.iter()).find_map(|&(var, v)| (var == k).then(|| v.to_owned()))
    }

    fn fs_layer(fs: FsPolicy) -> GrantLayer {
        layer(Capabilities {
            fs: Some(fs),
            ..Capabilities::default()
        })
    }

    fn running(places: &[&str]) -> GrantLayer {
        layer(Capabilities {
            exec: Some(ExecGrant::of(
                places.iter().map(|p| ExecKey::Path(lit(p))),
                [],
            )),
            ..Capabilities::default()
        })
    }

    /// The region for `op` of one layer allowing `allow` for both ops.
    fn region_of(
        op: FsOp,
        allow: &[FrozenPath],
        deny: &[FrozenPath],
        baseline: &Baseline,
    ) -> FsRules {
        let stack = stack([fs_layer(FsPolicy {
            read_prefixes: allow.to_vec(),
            write_prefixes: allow.to_vec(),
            deny_paths: deny.to_vec(),
        })]);
        region(&stack, op, baseline).expect("fs opined")
    }

    #[test]
    fn the_read_region_admits_the_system_reads_a_layer_never_named() {
        let runtime = core_runtime();
        let read = region_of(FsOp::Read, &[lit("/work")], &[], runtime.baseline());
        for f in runtime.baseline().allows() {
            assert!(read.evidence(f.own()).permits(), "{f:?}");
        }
    }

    #[test]
    fn an_exclusion_refuses_a_system_reads_path() {
        let runtime = core_runtime();
        let f = runtime
            .baseline()
            .allows()
            .next()
            .expect("a host has a baseline");
        let FsAllow::Prefix(prefix) = f else {
            panic!("the baseline holds prefixes: {f:?}");
        };
        let read = region_of(
            FsOp::Read,
            &[lit("/work")],
            std::slice::from_ref(&prefix.written),
            runtime.baseline(),
        );
        assert_eq!(read.evidence(f.own()), Evidence::BOTH);
        assert!(matches!(
            read.withheld(f.own()),
            Some(Withheld::Excluded { .. })
        ));
    }

    #[test]
    fn the_write_region_admits_no_system_reads_path() {
        let runtime = core_runtime();
        let write = region_of(FsOp::Write, &[lit("/work")], &[], runtime.baseline());
        for f in runtime.baseline().allows() {
            assert!(!write.evidence(f.own()).permits(), "{f:?}");
        }
    }

    /// Reading a folder is not writing it; writing one reads it.
    #[test]
    fn a_reading_layer_does_not_write_and_a_writing_layer_reads() {
        let (_tmp, root) = tmp();
        let work = made(&root, "work");
        let (baseline, file) = (Baseline::default(), trace(work.join("f")));
        let reads = stack([fs_layer(FsPolicy {
            read_prefixes: vec![spelled(&work)],
            ..FsPolicy::default()
        })]);
        assert!(reads.read(&baseline, &file).is_ok());
        assert!(matches!(
            reads.write(&baseline, &file),
            Err(Withheld::MissingAllowance)
        ));
        let writes = stack([fs_layer(FsPolicy {
            write_prefixes: vec![spelled(&work)],
            ..FsPolicy::default()
        })]);
        assert!(writes.read(&baseline, &file).is_ok());
        assert!(writes.write(&baseline, &file).is_ok());
    }

    /// Everywhere less an exclusion, met with a folder, is the folder less the
    /// exclusion.
    #[test]
    fn the_meet_of_everywhere_less_a_deny_with_a_folder_is_the_folder_less_the_deny() {
        let (_tmp, root) = tmp();
        let (work, secret) = (made(&root, "work"), made(&root, "secret"));
        std::fs::write(work.join(".env"), "").unwrap();
        let everywhere = table(&[FrozenPath::root()], &[spelled(&work.join(".env"))]);
        let met = everywhere.meet(table(&[spelled(&work)], &[]));
        assert!(permits(&met, &trace(work.join("f"))));
        assert!(!permits(&met, &trace(secret.join("f"))));
        assert!(!permits(&met, &trace(work.join(".env"))));
    }

    /// The baseline is an argument of the judgment: with it a read admits the
    /// baseline and what the layer names; without it, only the latter.
    #[test]
    fn read_with_and_without_the_system_reads_differ_exactly_on_the_system_reads() {
        let (_tmp, root) = tmp();
        let (work, system, other) = (
            made(&root, "work"),
            made(&root, "system"),
            made(&root, "other"),
        );
        let baseline = baseline_of(&[&system]);
        let reads = stack([fs_layer(FsPolicy {
            read_prefixes: vec![spelled(&work)],
            ..FsPolicy::default()
        })]);
        for (path, named, system_read) in [
            (work.join("f"), true, false),
            (system.join("lib"), false, true),
            (other.join("f"), false, false),
        ] {
            let access = trace(path);
            assert_eq!(reads.read(&Baseline::default(), &access).is_ok(), named);
            assert_eq!(reads.read(&baseline, &access).is_ok(), named || system_read);
        }
    }

    /// Law 7: a layer that reads nothing runs a program under the baseline, and
    /// is refused for reading it where the baseline is absent.
    #[test]
    fn a_program_under_the_system_reads_alone_is_readable_to_run() {
        let (_tmp, root) = tmp();
        let system = made(&root, "system");
        std::fs::write(system.join("prog"), "").unwrap();
        let baseline = baseline_of(&[&system]);
        let program = || Program::File {
            located: Box::new(located(system.join("prog"))),
            arg0: system.join("prog"),
        };
        let reads_nothing = stack([fs_layer(FsPolicy::default())]);
        assert!(reads_nothing.admit(&baseline, program()).is_ok());
        assert!(matches!(
            reads_nothing.admit(&Baseline::default(), program()),
            Err(ExecDenial::Read(_))
        ));
    }

    /// A host that cannot walk its own baseline cannot make a runtime, and says
    /// which spelling: here the home, which the toolchain rows are judged by.
    #[cfg(unix)]
    #[test]
    fn a_system_reads_that_cannot_be_walked_refuses_construction_naming_it() {
        let (_tmp, root) = tmp();
        let (a, b) = (root.join("a"), root.join("b"));
        std::os::unix::fs::symlink(&b, &a).unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        let home = a.join("home");
        let Err(why) = Baseline::of_home(utf8(&home).ok()) else {
            panic!("a baseline through a link cycle cannot be walked");
        };
        assert!(why.describe().contains(utf8(&home).unwrap()), "{why}");
    }

    /// An allowance is held where it was decoded: the link its spelling went
    /// through is retargeted, and the allowance stays on the old target.
    #[test]
    fn an_allowance_keeps_its_frozen_real_path() {
        let (_tmp, root) = tmp();
        let real = made(&root, "real");
        let other = made(&root, "other");
        let surface = root.join("surface");
        link_dir(&real, &surface);
        let stack = stack([fs_layer(FsPolicy {
            read_prefixes: vec![spelled(&surface)],
            ..FsPolicy::default()
        })]);
        #[cfg(unix)]
        std::fs::remove_file(&surface).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&surface).unwrap();
        link_dir(&other, &surface);
        let read = region(&stack, FsOp::Read, &Baseline::default()).unwrap();
        assert!(permits(&read, &trace(real.join("f"))));
        assert!(!permits(&read, &trace(surface.join("f"))));
    }

    /// An enclosing grant's run places are readable by a nested fs-only
    /// restriction; the nested grant's own are not made readable for those
    /// beneath it.
    #[test]
    fn pairing_looks_down_the_stack() {
        let baseline = Baseline::default();
        let reads_work = fs_layer(FsPolicy {
            read_prefixes: vec![lit("/work")],
            ..FsPolicy::default()
        });
        let nested = stack([running(&["/x/prog"]), reads_work]);
        assert!(nested.read(&baseline, &at("/x/prog")).is_ok());

        // Order: a layer that reads nothing and omits exec, beneath a layer
        // that runs `s` and omits fs, refuses `s`; the other way round permits.
        let reads_nothing = fs_layer(FsPolicy::default());
        let beneath = stack([reads_nothing.clone(), running(&["/x/prog"])]);
        assert!(beneath.read(&baseline, &at("/x/prog")).is_err());
        let above = stack([running(&["/x/prog"]), reads_nothing]);
        assert!(above.read(&baseline, &at("/x/prog")).is_ok());
    }

    /// An fs exclusion of a run place refuses it, naming the exclusion.
    #[test]
    fn an_exclusion_of_a_run_place_refuses_running_it() {
        let stack = stack([
            running(&["/x/prog"]),
            fs_layer(FsPolicy {
                read_prefixes: vec![lit("/")],
                deny_paths: vec![lit("/x/prog")],
                ..FsPolicy::default()
            }),
        ]);
        let why = stack.read(&Baseline::default(), &at("/x/prog"));
        assert!(matches!(why, Err(Withheld::Excluded { .. })), "{why:?}");
    }

    /// The meet holds a nested allow through the `\\?\`-verbatim spelling
    /// `std::fs::canonicalize` returns.  Gated because the head fold of
    /// `path_within` fires only under a real `cfg!(windows)` build; the
    /// spellings are the host's own, so no fixture maps them.
    #[cfg(windows)]
    #[test]
    fn the_meet_admits_a_windows_verbatim_prefix_variant() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let sub = native(&format!(r"\\?\{}\sub", utf8(&work).unwrap()));
        let met = table(&[spelled(&work)], &[]).meet(table(std::slice::from_ref(&sub), &[]));
        assert_eq!(
            live(&met),
            [FsAllow::Prefix(GrantPath::<Trace>::walk(sub).unwrap())]
        );
    }

    /// A present directory's spellings normalise equally, whatever their
    /// separator, drive letter's case or, on a case-insensitive volume, name
    /// case; absent components keep the case written and so differ.  Gated
    /// like the verbatim test above.
    #[cfg(windows)]
    #[test]
    fn the_meet_folds_a_windows_spelling_of_a_present_directory_and_keeps_an_absent_name_s_case() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let outer = || table(&[spelled(&work)], &[]);
        let s = utf8(&work).unwrap();
        // `c:/…/work/sub`: separator and drive case fold.
        let slashed = format!(
            "{}{}/sub",
            s[..1].to_ascii_lowercase(),
            s[1..].replace('\\', "/")
        );
        let sub = native(&slashed);
        let met = outer().meet(table(std::slice::from_ref(&sub), &[]));
        assert_eq!(
            live(&met),
            [FsAllow::Prefix(GrantPath::<Trace>::walk(sub).unwrap())]
        );
        // `…\WORK\sub`: a present directory is held under its stored name, so
        // the spelling's case is the volume's business and the allow survives.
        let upper = native(&format!("{}\\WORK\\sub", utf8(tmp.path()).unwrap()));
        let met = outer().meet(table(std::slice::from_ref(&upper), &[]));
        assert_eq!(
            live(&met),
            [FsAllow::Prefix(GrantPath::<Trace>::walk(upper).unwrap())]
        );
        // Absent components keep the case written: `ABSENT` is not `absent`.
        let absent = || table(&[spelled(&tmp.path().join("absent"))], &[]);
        let other = native(&format!("{}\\ABSENT\\sub", utf8(tmp.path()).unwrap()));
        assert_eq!(
            live(&absent().meet(table(&[other], &[]))),
            Vec::<FsAllow>::new()
        );
    }

    /// A stack that reads under `root` but for the `denied` names of it.
    fn reading_all_but(root: &Path, denied: &[&str]) -> GrantStack {
        stack([layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![spelled(root)],
                deny_paths: denied
                    .iter()
                    .map(|name| spelled(&root.join(name)))
                    .collect(),
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
        })])
    }

    fn held_dir(path: &Path) -> Dir {
        let spelling = LexicalPath::absolute(path).expect("a temp path is absolute");
        crate::path::walk_dir(&spelling).unwrap()
    }

    /// A walk failing under a denied name is refused, not reported absent,
    /// whichever kind `locate` walks to; under an allowance the failure
    /// is the walk's.
    #[test]
    fn locate_refuses_a_denied_name_that_names_nothing() {
        fn told<H: Handle>(grants: &GrantStack, at: &LexicalPath) -> Option<LocateError> {
            grants.locate::<Reading, H>(&Baseline::default(), at).err()
        }
        let (_tmp, root) = tmp();
        made(&root, "secret");
        let grants = reading_all_but(&root, &["secret"]);
        let at = |name: &str| LexicalPath::absolute(&root.join(name)).unwrap();
        let kinds: [fn(&GrantStack, &LexicalPath) -> Option<LocateError>; 2] =
            [told::<Located>, told::<Dir>];
        for locate in kinds {
            for name in ["secret/gone", "secret/gone/f"] {
                let denied = locate(&grants, &at(name));
                assert!(
                    matches!(denied, Some(LocateError::Refused(_))),
                    "{name}: {denied:?}"
                );
            }
            let open = locate(&grants, &at("gone/f"));
            assert!(
                matches!(&open, Some(LocateError::Io(e)) if e.kind() == io::ErrorKind::NotFound),
                "{open:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn judge_failure_exempts_direct_discard_and_judges_parent_traversals() {
        let (_tmp, root) = tmp();
        let work = made(&root, "work");
        let secret = made(&root, "secret");
        let link = work.join("l");
        link_dir(&secret.join("missing"), &link);
        let depth = root.components().count() - 1;
        let ups: PathBuf = std::iter::repeat_n("..", depth + 2).collect();
        let indirect = LexicalPath::absolute(&link.join(ups).join("dev/null")).unwrap();
        let direct = LexicalPath::absolute_str("/dev/null").unwrap();
        assert!(indirect.is_discard() && !indirect.is_direct_discard());
        assert!(direct.is_direct_discard());

        let grants = reading_all_but(&root, &["secret"]);
        let not_found = io::Error::from(io::ErrorKind::NotFound);
        assert!(
            grants
                .judge_failure(&Baseline::default(), FsOp::Read, &direct, &not_found)
                .is_ok()
        );
        assert!(matches!(
            grants.judge_failure(&Baseline::default(), FsOp::Read, &indirect, &not_found),
            Err(LocateError::Refused(_))
        ));
    }

    #[test]
    fn a_read_region_refuses_a_denied_directory() {
        let (_tmp, root) = tmp();
        let (open, secret) = (made(&root, "open"), made(&root, "secret"));
        let region = reading_all_but(&root, &["secret"]).read_region(&Baseline::default());
        assert!(region.judge(held_dir(&open)).is_ok());
        assert!(matches!(
            region.judge(held_dir(&secret)),
            Err(Withheld::Excluded { .. })
        ));
    }

    /// A listing is judged by what it saw of each entry; an entry it could not
    /// state, gone since the names were read, has only its position.
    #[test]
    fn a_listing_is_judged_by_what_it_saw_and_an_entry_gone_by_its_position() {
        let (_tmp, root) = tmp();
        for name in ["ok", "secret", "gone", "secret-gone"] {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        let region =
            reading_all_but(&root, &["secret", "secret-gone"]).read_region(&Baseline::default());
        let Ok(dir) = region.judge(held_dir(&root)) else {
            panic!("the root is readable");
        };
        let listing = dir.read_dir().unwrap();
        std::fs::remove_file(root.join("gone")).unwrap();
        std::fs::remove_file(root.join("secret-gone")).unwrap();
        let judged: Vec<_> = listing
            .map(|entry| {
                let name = entry.name().as_os_str().to_str().unwrap().to_owned();
                (name, entry.listed().is_some(), region.admits(&entry))
            })
            .collect();
        let expected = [
            ("gone", false, true),
            ("ok", true, true),
            ("secret", true, false),
            ("secret-gone", false, false),
        ];
        assert_eq!(
            judged,
            expected.map(|(name, seen, admitted)| (name.to_owned(), seen, admitted))
        );
    }

    /// The listing keeps names, not old identities: a replacement hard link
    /// to an excluded object must not inherit the listed name's old verdict.
    #[test]
    fn a_listing_judges_the_object_present_when_its_entry_is_reached() {
        let (_tmp, root) = tmp();
        for name in ["ok", "secret"] {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        let region = reading_all_but(&root, &["secret"]).read_region(&Baseline::default());
        let Ok(dir) = region.judge(held_dir(&root)) else {
            panic!("the root is readable");
        };
        let mut listing = dir.read_dir().unwrap();
        std::fs::remove_file(root.join("ok")).unwrap();
        std::fs::hard_link(root.join("secret"), root.join("ok")).unwrap();

        let entry = listing.next().unwrap();
        assert_eq!(entry.name().as_os_str(), "ok");
        assert!(entry.listed().is_some());
        assert!(!region.admits(&entry));
    }

    /// Both enforcers, the in-process guard and the sandbox projection, read
    /// `target` under `grants` as `expected`.
    #[track_caller]
    fn assert_reads(grants: &GrantStack, target: &Trace, expected: bool) {
        use crate::authority::sandbox::{FsProjection, SandboxProjection};
        let baseline = Baseline::default();
        assert_eq!(grants.admits_fs(&baseline, FsOp::Read, target), expected);
        let proj = SandboxProjection::of(grants, &baseline, None).expect("restricted fs projects");
        let FsProjection::Restricted(lists) = &proj.fs else {
            panic!("fs projection must be Restricted");
        };
        let projected = FsRules::new(lists.read.iter().cloned(), lists.deny.iter().cloned());
        assert_eq!(
            projected.evidence(Subject::Access(target)).permits(),
            expected
        );
    }

    /// Writes an executable file at `path`.
    fn executable(path: &Path) {
        std::fs::write(path, b"x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn grant_stack_meet_denies_cross_chain_exec_to_fs_widening_in_both_directions() {
        let (_tmp, root) = tmp();
        let secret = root.join("secret");
        executable(&secret);
        let secret_trace = trace(&secret);
        let exec_only = GrantStack::of_chain(vec![layer(Capabilities {
            exec: Some(ExecGrant::of([ExecKey::Path(spelled(&secret))], [])),
            fs: None,
            ..Capabilities::default()
        })]);
        let empty_fs = GrantStack::of_chain(vec![layer(Capabilities {
            exec: None,
            fs: Some(FsPolicy::default()),
            ..Capabilities::default()
        })]);

        // Within one chain, an outer exec allowance feeds an inner fs layer.
        let mut single_chain = exec_only.clone();
        for l in empty_fs.clone() {
            single_chain.push(l);
        }
        assert!(single_chain.admits_fs(&Baseline::default(), FsOp::Read, &secret_trace));

        assert_reads(
            &exec_only.clone().meet(empty_fs.clone()),
            &secret_trace,
            false,
        );
        assert_reads(&empty_fs.meet(exec_only), &secret_trace, false);
    }

    #[test]
    fn grant_stack_meet_is_idempotent_and_slice_from_preserves_chain_boundaries() {
        use crate::authority::policy::{EditorVerb, Flag, Gpu, Net, ShellVerb};
        use crate::authority::sandbox::SandboxProjection;
        let (_tmp, root) = tmp();
        let a = made(&root, "a");
        let b = made(&root, "b");
        let prog = a.join("prog");
        std::fs::write(&prog, b"x").unwrap();
        std::fs::write(a.join("secret"), b"s").unwrap();
        std::fs::write(b.join("other"), b"b").unwrap();

        let baseline = Baseline::default();
        let chain_one = stack([
            layer(Capabilities {
                exec: Some(ExecGrant::of([ExecKey::Path(spelled(&prog))], [])),
                fs: Some(FsPolicy {
                    read_prefixes: vec![spelled(&a), spelled(&b)],
                    write_prefixes: vec![spelled(&a)],
                    deny_paths: vec![spelled(&a.join("secret"))],
                }),
                net: Some(Net::Offline),
                ..Capabilities::default()
            }),
            layer(Capabilities {
                fs: Some(FsPolicy {
                    read_prefixes: vec![spelled(&a)],
                    ..FsPolicy::default()
                }),
                gpu: Some(Gpu::Withheld),
                shell: Some(std::iter::once(ShellVerb::Chdir).collect()),
                ..Capabilities::default()
            }),
        ]);
        let c = chain_one.meet(GrantStack::of_chain(vec![layer(Capabilities {
            editor: Some(std::iter::once(EditorVerb::Read).collect()),
            ..Capabilities::default()
        })]));
        let observe = |g: &GrantStack| {
            let seen = [&prog, &a.join("secret"), &b.join("other")].map(|target| {
                let spelling = LexicalPath::absolute(target).expect("a temp path is absolute");
                let located = crate::path::walk(&spelling, crate::path::LeafMode::Follow).unwrap();
                let program = Program::File {
                    arg0: target.clone(),
                    located: Box::new(located),
                };
                let t = trace(target);
                (
                    g.admits_fs(&baseline, FsOp::Read, &t),
                    g.admits_fs(&baseline, FsOp::Write, &t),
                    g.admit(&baseline, program).is_ok(),
                )
            });
            let flags = [
                Flag::Shell(ShellVerb::Chdir),
                Flag::Shell(ShellVerb::Detach),
                Flag::Editor(EditorVerb::Read),
                Flag::Editor(EditorVerb::Write),
            ]
            .map(|flag| g.permits(flag));
            let projection = SandboxProjection::of(g, &baseline, None);
            (seen, flags, g.net(), g.gpu(), projection)
        };
        assert_eq!(observe(&c.clone().meet(c.clone())), observe(&c));

        // `slice_from(1)` drops the leading `GrantLayer::root()` and keeps the cut between chains.
        let sliced = c.slice_from(1);
        assert_eq!(sliced.chains().count(), 2);
        assert!(sliced.layers().all(|l| *l != GrantLayer::root()));
    }

    #[test]
    fn slice_from_preserves_birth_vs_rebirth_equivalence() {
        let (_tmp, root) = tmp();
        let work = made(&root, "work");
        let sub = made(&work, "sub");
        let tool = made(&root, "opt").join("tool");
        let secret = root.join("secret");
        for path in [&tool, &secret, &sub.join("f")] {
            executable(path);
        }
        let (secret_trace, tool_trace, sub_trace) =
            (trace(&secret), trace(&tool), trace(sub.join("f")));
        let runs = |path: &Path| ExecGrant::of([ExecKey::Path(spelled(path))], []);
        let reads = |dir: &Path| FsPolicy {
            read_prefixes: vec![spelled(dir)],
            ..FsPolicy::default()
        };
        let grant = |exec: Option<ExecGrant>, fs: Option<FsPolicy>| {
            layer(Capabilities {
                exec,
                fs,
                ..Capabilities::default()
            })
        };

        // An exec seed in the narrowing grants no read across the cut.
        let empty_exec = grant(Some(ExecGrant::default()), None);
        let birth = stack([
            empty_exec.clone(),
            grant(Some(runs(&secret)), Some(FsPolicy::default())),
        ]);
        assert_reads(&birth, &secret_trace, false);
        assert_reads(
            &stack([empty_exec]).meet(birth.slice_from(2)),
            &secret_trace,
            false,
        );

        // A helper keeps its reads under the same ceiling, and loses the
        // exec-implied one under a ceiling that withdraws the exec.
        let same = grant(Some(runs(&tool)), Some(reads(&work)));
        let birth = stack([same.clone(), grant(None, Some(reads(&sub)))]);
        assert_reads(&birth, &tool_trace, true);
        assert_reads(&birth, &sub_trace, true);
        let recorded = birth.slice_from(2);
        let replaced = stack([same]).meet(recorded.clone());
        assert_reads(&replaced, &tool_trace, true);
        assert_reads(&replaced, &sub_trace, true);
        let withdrawn = grant(Some(ExecGrant::default()), Some(reads(&work)));
        let withdrawn = stack([withdrawn]).meet(recorded);
        assert_reads(&withdrawn, &tool_trace, false);
        assert_reads(&withdrawn, &sub_trace, true);
    }
}
