//! Filesystem rules shared by the guard and sandbox projection.
//!
//! Each layer's read region includes its write prefixes and the run places
//! of its chain's exec meet through that layer, over each peer beneath it
//! apart ([`nest`]). The [`Baseline`] is joined after meeting the layers;
//! exclusions still apply to it.

use super::exec::{ExecRules, nest};
use super::lattice::{Extent, GrantPath, Peers};
use super::table::{Allows, Denies, Table, Withheld, rehold_each};
use super::{GrantStack, Join, Layer, Meet};
use crate::authority::grant::freeze::host_absolute;
use crate::authority::grant::value::{Grant, Item, Side, items, said};
use crate::data::datum::Datum;
use crate::error::Error;
use crate::path::{
    Depth, DirEntry, Excluded, Handle, LexicalPath, Located, MatchedBy, ObjectId, Op, Reading,
    RealPath, Subject, Trace, Walked, Writing, failure_trace,
};
use std::collections::BTreeSet;
use std::io;
use std::marker::PhantomData;
use std::path::Path;
use strum::IntoStaticStr;

/// Which fs table a check consults.  The order is load-bearing: `Write`
/// grants `Read` too, and [`FsLayer`] keeps each prefix at its greatest op.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Datum, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum FsOp {
    Read,
    Write,
}

/// Authority for [`Handle::judged`], minted by the filesystem judgments or [`Ungoverned`].
pub struct Verdict<O: Op>(PhantomData<O>);

/// An allowance of an fs table: `any`, a prefix as the author wrote it and
/// resolved, or a place exec runs.  The last two are positions, so a place reads
/// as a prefix whether exec runs it as a file or a directory, and containment is
/// transitive across every pair.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub enum FsAllow {
    /// Every file, naming no place.
    Any,
    Prefix(GrantPath<Extent>),
    RunPlace(RealPath),
}

/// Only the read table includes exec run places.
pub(crate) type FsRules = Table<FsAllow, GrantPath<Excluded>>;

/// A layer's files: the places it reads and those it writes and so reads; what
/// it excludes from reading and so writing, and what from writing alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum)]
pub struct FsLayer {
    read: BTreeSet<FsAllow>,
    write: BTreeSet<FsAllow>,
    denies: BTreeSet<GrantPath<Excluded>>,
    write_denies: BTreeSet<GrantPath<Excluded>>,
}

impl FsLayer {
    pub(crate) fn new(
        read: impl IntoIterator<Item = FsAllow>,
        write: impl IntoIterator<Item = FsAllow>,
        deny: impl IntoIterator<Item = GrantPath<Excluded>>,
        deny_write: impl IntoIterator<Item = GrantPath<Excluded>>,
    ) -> Self {
        Self {
            read: read.into_iter().collect(),
            write: write.into_iter().collect(),
            denies: deny.into_iter().collect(),
            write_denies: deny_write.into_iter().collect(),
        }
        .canonical()
    }

    /// `any`, read and written.
    pub(crate) fn any() -> Self {
        Self::new([], [FsAllow::Any], [], [])
    }

    pub(crate) fn is_any(&self) -> bool {
        *self == Self::any()
    }

    /// Denotes `t`.  Writing reads, so writing everywhere reads everywhere too;
    /// everywhere is what a spelling that walked to the root also is.
    pub(crate) fn is_top(&self) -> bool {
        self.denies().next().is_none() && self.writes_everywhere()
    }

    /// Whether no place bounds what may be written, whatever is denied.
    pub(super) fn writes_everywhere(&self) -> bool {
        self.write.iter().any(|at| at.real().is_none())
    }

    /// `any` absorbs what is allowed beside it; what is written is not listed as
    /// read too.
    fn canonical(mut self) -> Self {
        for places in [&mut self.read, &mut self.write] {
            if places.contains(&FsAllow::Any) {
                *places = [FsAllow::Any].into();
            }
        }
        let every = self.write.contains(&FsAllow::Any);
        (self.read).retain(|place| !every && !self.write.contains(place));
        self
    }

    /// Take hold again of every exclusion's objects.
    pub(super) fn rehold(&mut self) {
        for denies in [&mut self.denies, &mut self.write_denies] {
            rehold_each(denies, |deny| deny.real.rehold());
        }
    }

    /// What is granted for `op`: what is written is read too.
    pub(crate) fn allows(&self, op: FsOp) -> impl Iterator<Item = &FsAllow> {
        let read = (op == FsOp::Read).then_some(&self.read);
        self.write.iter().chain(read.into_iter().flatten())
    }

    /// What the layer excludes, each with the least op it takes away.
    pub(crate) fn denies(&self) -> impl Iterator<Item = (FsOp, &GrantPath<Excluded>)> {
        let outright = self.denies.iter().map(|deny| (FsOp::Read, deny));
        outright.chain(self.write_denies.iter().map(|deny| (FsOp::Write, deny)))
    }

    pub(crate) fn table(&self, op: FsOp) -> FsRules {
        FsRules::new(
            self.allows(op).cloned(),
            (self.denies())
                .filter(|&(from, _)| from <= op)
                .map(|(_, deny)| deny.clone()),
        )
    }

    /// The files of the grant that this is, resolved.
    pub(super) fn written(&self) -> Grant {
        let allowed =
            |set: &BTreeSet<FsAllow>| items(set.iter().map(|at| at.stated().map(|at| &at.written)));
        let denied = |set: &BTreeSet<GrantPath<Excluded>>| {
            said(items(set.iter().map(|at| Some(&at.written))), &[])
        };
        let (mut read, write) = (allowed(&self.read), allowed(&self.write));
        // An extension may resolve the same spelling to a different position.
        read.retain(|at| !write.contains(at));
        Grant {
            allow: Side {
                // An empty list still names its subject.
                read: (write.is_empty() || !read.is_empty()).then_some(read),
                write: said(write, &[Item::Any]).filter(|write| !write.is_empty()),
                ..Side::default()
            },
            deny: Side {
                read: denied(&self.denies),
                write: denied(&self.write_denies),
                ..Side::default()
            },
        }
    }
}

impl Layer {
    /// This layer without the places it writes in `folder`, which is denied writing where
    /// a place around it is written.
    ///
    /// # Errors
    /// The walk of `folder`.
    pub fn unwritten_in(mut self, folder: &Path) -> Result<Self, Error> {
        let denied = GrantPath::<Excluded>::walked(host_absolute(folder)?)?;
        let (at, write) = (denied.real.followed().real(), &mut self.files.write);
        write.retain(|allow| !allow.real().is_some_and(|real| at.contains(real)));
        if (write.iter()).any(|allow| allow.real().is_none_or(|real| real.contains(at))) {
            self.files.write_denies.insert(denied);
        }
        Ok(self)
    }
}

impl Join for FsLayer {
    fn join(mut self, other: Self) -> Self {
        self.read.extend(other.read);
        self.write.extend(other.write);
        self.denies.extend(other.denies);
        self.write_denies.extend(other.write_denies);
        self.canonical()
    }
}

impl FsAllow {
    /// The place that a grant states, which `any` does not.
    pub(crate) fn stated(&self) -> Option<&GrantPath<Extent>> {
        match self {
            Self::Prefix(prefix) => Some(prefix),
            Self::Any | Self::RunPlace(_) => None,
        }
    }

    /// The position this allowance holds from; `None` for everywhere.
    pub(crate) fn real(&self) -> Option<&RealPath> {
        match self {
            Self::Any => None,
            Self::Prefix(prefix) => prefix.real.real(),
            Self::RunPlace(place) => Some(place),
        }
    }
}

/// `Everywhere` contains every subject, which only an allowance that holds
/// everywhere does; a position contains what it is the prefix of, and never
/// everywhere.
impl Allows for FsAllow {
    type Subject<'a> = Subject<'a>;

    fn contains(&self, subject: Subject<'_>) -> bool {
        match self {
            Self::Any => true,
            Self::Prefix(prefix) => prefix.real.contains(subject),
            Self::RunPlace(place) => subject.beneath(place),
        }
    }

    fn own(&self) -> Subject<'_> {
        match self {
            Self::Any => Subject::Everywhere,
            Self::Prefix(prefix) => prefix.real.own(),
            Self::RunPlace(position) => Subject::Position(position),
        }
    }
}

impl Denies<FsAllow> for GrantPath<Excluded> {
    fn matches(&self, subject: Subject<'_>) -> Option<MatchedBy> {
        self.real.matches(subject, Depth::Within)
    }
}

/// Host system reads and boot-image protection, outside the grant stack.
///
/// The image a bundled tool reads, and pinned objects no write may alter.
/// Constructed once per runtime; never carried by a grant or sent.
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

/// Every file, by `any`: the unit of the meet.
pub(crate) fn any() -> FsRules {
    FsRules::new([FsAllow::Any], [])
}

/// The places that `rules` allow; `None` where they allow every one.
pub(crate) fn places(rules: &FsRules) -> Option<Vec<RealPath>> {
    rules.live().map(|at| at.real().cloned()).collect()
}

fn chain_region(chain: &[Peers], op: FsOp) -> FsRules {
    if op == FsOp::Write {
        let writes = chain.iter().flatten().map(|layer| layer.files.table(op));
        return writes.fold(any(), Meet::meet);
    }
    let (mut reads, mut runs) = (any(), vec![ExecRules::any()]);
    let speaks = |layer: &&Layer| !layer.files.is_any();
    let last = chain
        .iter()
        .rposition(|peers| peers.iter().any(|l| speaks(&l)));
    for peers in &chain[..last.map_or(0, |last| last + 1)] {
        let paired = nest(&runs, peers);
        for (layer, runs) in paired.iter().filter(|(layer, _)| speaks(layer)) {
            let places = Table::new(runs.places(), []);
            reads = reads.meet(layer.files.table(op).join(places));
        }
        runs = paired.into_iter().map(|(_, runs)| runs).collect();
    }
    reads
}

/// The stack's table for `op`: meet the fs regions of its independent chains.
/// For `Read` only, pair each layer that speaks of files with its chain's
/// running exec meet and join the [`Baseline`] after the meet; exclusions still
/// apply to it.
pub(crate) fn region(grants: &GrantStack, op: FsOp, baseline: &Baseline) -> FsRules {
    let met = (grants.chains()).fold(any(), |met, chain| met.meet(chain_region(chain, op)));
    match op {
        FsOp::Read => met.join(Table::new(baseline.allows().cloned(), [])),
        FsOp::Write => met,
    }
}

/// The read region folded once, for a walk that judges many objects.
#[derive(Clone, Debug)]
pub struct ReadRegion {
    rules: FsRules,
    /// Whether some layer restricts: then no process's memory is read.
    restrictive: bool,
}

/// Filesystem authority outside the grant stack, restricted to typed sites.
pub struct Ungoverned;

impl Ungoverned {
    pub fn read<H: Handle>(h: H) -> H::As<Reading> {
        h.judged(Verdict(PhantomData))
    }

    pub fn region() -> ReadRegion {
        ReadRegion {
            rules: any(),
            restrictive: false,
        }
    }

    pub(crate) fn write<H: Handle>(h: H) -> H::As<Writing> {
        h.judged(Verdict(PhantomData))
    }
}

impl ReadRegion {
    fn withheld(&self, s: Subject<'_>) -> Result<(), Withheld<GrantPath<Excluded>>> {
        self.rules.admits(s)
    }

    /// Judge `h` for reading.
    ///
    /// # Errors
    /// What withholds it.
    pub(crate) fn judge<H: Handle>(
        &self,
        h: H,
    ) -> Result<H::As<Reading>, Withheld<GrantPath<Excluded>>> {
        self.withheld(Subject::Access(h.trace()))?;
        if self.restrictive && h.is_process_memory() {
            return Err(Withheld::MissingAllowance);
        }
        Ok(h.judged(Verdict(PhantomData)))
    }

    /// The object at `rp`.
    ///
    /// # Errors
    /// `PermissionDenied` where the region refuses it, or the name of a walk
    /// that failed; else the walk's.
    pub(crate) fn locate(&self, rp: &LexicalPath) -> io::Result<Located<Reading>> {
        let denied = |_| io::Error::from(io::ErrorKind::PermissionDenied);
        let located = Located::walk(rp).or_else(|e| {
            self.withheld(Subject::Access(&failure_trace(rp, &e)?))
                .map_err(denied)?;
            Err(e)
        })?;
        self.judge(located).map_err(denied)
    }

    /// Whether `folder`, or anything that an allowance places inside it, may be read.  An
    /// exclusion inside it is not looked at, so this may say yes too often, never no.
    pub fn reaches(&self, folder: &Trace) -> bool {
        self.withheld(Subject::Access(folder)).is_ok()
            || (self.rules.live())
                .any(|allow| allow.real().is_some_and(|at| folder.real().contains(at)))
    }

    /// Whether `error`, of reading a file, is this region's refusal ([`Self::locate`]) and
    /// not the system's, which has a number.
    pub(crate) fn refuses(&self, error: &io::Error) -> bool {
        let denied = error.kind() == io::ErrorKind::PermissionDenied;
        self.restrictive && denied && error.raw_os_error().is_none()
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
    Withheld(Withheld<GrantPath<Excluded>>),
    /// A process's memory, where commands are confined: ral's own holds what
    /// confines them.
    Memory,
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
    pub(crate) fn read(
        &self,
        baseline: &Baseline,
        trace: &Trace,
    ) -> Result<(), Withheld<GrantPath<Excluded>>> {
        self.read_region(baseline).withheld(Subject::Access(trace))
    }

    /// The read region, folded now.
    pub fn read_region(&self, baseline: &Baseline) -> ReadRegion {
        ReadRegion {
            rules: region(self, FsOp::Read, baseline),
            restrictive: self.is_restrictive(),
        }
    }

    /// Writes check pinned binary identities before consulting the stack.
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
    /// the handle vouched for, unless it is a process's memory and commands are
    /// confined.  With [`judge_named`](Self::judge_named), one of the places the stack's
    /// evidence becomes authority; the other is [`ReadRegion::judge`], whose handles are never lent to a command.
    ///
    /// # Errors
    /// [`Refused`].
    pub fn judge<O: Op, H: Handle>(&self, baseline: &Baseline, h: H) -> Result<H::As<O>, Refused> {
        self.refusal_fs(baseline, O::FS, h.trace())?;
        if self.is_restrictive() && h.is_process_memory() {
            return Err(Refused::Memory);
        }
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
        self.judge_named::<O, H>(baseline, rp, held)
            .map_err(LocateError::Refused)
    }

    /// [`judge`](Self::judge) of `h`, which `rp` was walked to. The discard
    /// device is always permitted by its own name, and by no link to it.
    ///
    /// # Errors
    /// [`Refused`].
    pub(crate) fn judge_named<O: Op, H: Handle>(
        &self,
        baseline: &Baseline,
        rp: &LexicalPath,
        h: H,
    ) -> Result<H::As<O>, Refused> {
        if rp.is_direct_discard() && h.trace().real().as_path() == rp.clone().folded().as_path() {
            return Ok(h.judged(Verdict(PhantomData)));
        }
        self.judge(baseline, h)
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
    pub(crate) fn write(
        &self,
        baseline: &Baseline,
        trace: &Trace,
    ) -> Result<(), Withheld<GrantPath<Excluded>>> {
        region(self, FsOp::Write, baseline).admits(Subject::Access(trace))
    }

    /// Whether only an exclusion withholds the read of `trace`, which is all a
    /// bundled tool needs of ral's binary.
    pub(crate) fn read_not_excluded(
        &self,
        baseline: &Baseline,
        trace: &Trace,
    ) -> Result<(), Withheld<GrantPath<Excluded>>> {
        match region(self, FsOp::Read, baseline).withheld(Subject::Access(trace)) {
            Some(excluded @ Withheld::Excluded { .. }) => Err(excluded),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{Grant, Target, listed};
    use crate::authority::policy::{ExecDenial, Program};
    use crate::path::{Dir, GrantSpelling, Located, utf8};
    use crate::test_helper::{Tree, absolute, layer, located, stack, trace};
    use std::path::Path;
    #[cfg(unix)]
    use std::path::PathBuf;

    /// A `/`-rooted fixture name as a spelling on this host: a name below a
    /// place nothing occupies, `/` itself the universal prefix.
    fn lit(s: &str) -> GrantSpelling {
        match s {
            "/" => GrantSpelling::root(),
            _ => GrantSpelling::new(&Tree::nowhere().at(s)),
        }
    }

    /// A Windows spelling taken exactly as written: the `cfg(windows)` tests
    /// below judge the host's own spellings, which no [`lit`] mapping may
    /// rewrite.
    #[cfg(windows)]
    fn native(s: &str) -> GrantSpelling {
        GrantSpelling::new(s)
    }

    /// The access to `path`, a `/`-rooted fixture name, walked as it is: an
    /// absent path is its own lexical position.
    fn at(path: &str) -> Trace {
        trace(Tree::nowhere().path(path))
    }

    fn table(allows: &[GrantSpelling], denies: &[GrantSpelling]) -> FsRules {
        FsRules::new(
            (allows.iter().cloned()).map(|p| FsAllow::Prefix(GrantPath::<Trace>::walk(p).unwrap())),
            denies
                .iter()
                .cloned()
                .map(|p| GrantPath::<Excluded>::walk(p).unwrap()),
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

    /// `link`, a directory link to `target`.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }

    fn spelled(path: &Path) -> GrantSpelling {
        GrantSpelling::new(utf8(path).unwrap())
    }

    #[test]
    fn the_meet_keeps_the_deeper_prefix_of_each_overlapping_pair() {
        let met = table(&[lit("/a"), lit("/b")], &[]).meet(table(&[lit("/a/x"), lit("/c")], &[]));
        assert_eq!(live(&met), prefixes(&["/a/x"]));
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
                scope: Box::new(GrantPath::<Excluded>::walk(lit("/d/Secrets")).unwrap()),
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

    /// Regression: the ceiling holds every path without shrinking to a
    /// drive.  A resolver anchors a driveless path to a cwd, so the
    /// universal root once came back as the root of whichever drive the
    /// process ran from: a session launched from `D:` lost a `%TEMP%` on
    /// `C:`, the shape GitHub's Windows runners have.
    #[test]
    fn the_root_is_the_universal_prefix() {
        let root = GrantPath::<Trace>::walk(GrantSpelling::root()).unwrap();
        assert_eq!(root.real, Extent::default());
        let region = table(&[GrantSpelling::root()], &[]);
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

    /// A prefix is judged by where it resolves, whatever it spells.  Security
    /// regression: a grant that lexically nests under a ceiling but resolves
    /// outside it must not survive the meet, or the OS sandbox would show the
    /// link's target.
    #[test]
    fn a_prefix_holds_by_its_resolved_form_not_its_spelling() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/ceiling/", "/outside/"]);
        let [ceiling, outside] = ["/ceiling", "/outside"].map(|p| spelled(&tree.path(p)));
        let link = tree.path("/ceiling/link");
        link_dir(&tree.path("/outside"), &link);
        let link = spelled(&link);
        let (inside, target) = (tree.path("/ceiling/f"), tree.path("/outside/f"));

        let linked = table(std::slice::from_ref(&link), &[]);
        assert!(permits(&linked, &trace(&target)));
        assert!(!permits(&linked, &trace(&inside)));
        let met = table(std::slice::from_ref(&ceiling), &[]).meet(linked);
        assert_eq!(live(&met), []);

        let denied = table(&[ceiling, outside], &[link]);
        assert!(!permits(&denied, &trace(&target)));
        assert!(permits(&denied, &trace(&inside)));
    }

    /// An allowance is held where it was decoded: the link its spelling went
    /// through is retargeted, and the allowance stays on the old target.
    #[test]
    fn an_allowance_keeps_its_frozen_real_path() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/real/", "/other/"]);
        let link = tree.path("/surface");
        link_dir(&tree.path("/real"), &link);
        let frozen = table(&[spelled(&link)], &[]);
        #[cfg(unix)]
        std::fs::remove_file(&link).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&link).unwrap();
        link_dir(&tree.path("/other"), &link);
        assert!(permits(&frozen, &trace(tree.path("/real/f"))));
        assert!(!permits(&frozen, &trace(link.join("f"))));
    }

    /// `files`, `any` where `None`, running `run`.
    fn grant(run: Option<Vec<Target>>, files: Option<Grant>) -> Layer {
        let mut grant = files.unwrap_or_default();
        grant.allow.run = run.and_then(listed);
        layer(grant)
    }

    fn runs(path: &Path) -> Vec<Target> {
        vec![Target::File(absolute(path))]
    }

    fn files(allow: Side, deny: Vec<crate::authority::grant::freeze::WrittenPath>) -> Grant {
        Grant {
            allow,
            deny: Side {
                read: listed(deny),
                ..Side::default()
            },
        }
    }

    fn reading(path: &Path) -> Grant {
        let allow = Side {
            read: listed([absolute(path)]),
            ..Side::default()
        };
        files(allow, vec![])
    }

    fn no_files() -> Grant {
        let allow = Side {
            read: listed([]),
            ..Side::default()
        };
        files(allow, vec![])
    }

    /// The system reads join every read region, yield to its exclusions, and
    /// are never written; a program among them runs (law 7).
    #[test]
    fn system_reads_are_read_unless_excluded_and_never_written() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(
            tmp.path(),
            ["/work/", "/system/prog", "/secret/f", "/other/"],
        );
        let baseline: Baseline = ["/system", "/secret"]
            .map(|d| FsAllow::Prefix(GrantPath::<Trace>::walk(spelled(&tree.path(d))).unwrap()))
            .into_iter()
            .collect();
        let work = absolute(tree.path("/work"));
        let allow = Side {
            read: listed([work.clone()]),
            write: listed([work]),
            ..Side::default()
        };
        let secret = vec![absolute(tree.path("/secret"))];
        let stack = stack([grant(None, Some(files(allow, secret)))]);
        for (p, named, floor) in [
            ("/work/f", true, true),
            ("/system/prog", false, true),
            ("/secret/f", false, false),
            ("/other/f", false, false),
        ] {
            let access = trace(tree.path(p));
            let none = Baseline::default();
            assert_eq!(stack.read(&none, &access).is_ok(), named, "{p}");
            assert_eq!(stack.read(&baseline, &access).is_ok(), floor, "{p}");
            assert_eq!(stack.write(&baseline, &access).is_ok(), named, "{p}");
        }
        let program = || Program::File {
            located: Box::new(located(tree.path("/system/prog"))),
            arg0: "prog".into(),
        };
        assert!(stack.admit(&baseline, program()).is_ok());
        assert!(matches!(
            stack.admit(&Baseline::default(), program()),
            Err(ExecDenial::Read(Withheld::MissingAllowance))
        ));
    }

    /// Reading a folder is not writing it; writing one reads it.
    #[test]
    fn a_reading_layer_does_not_write_and_a_writing_layer_reads() {
        let (work, file) = (Tree::nowhere().path("/work"), at("/work/f"));
        let allow = Side {
            write: listed([absolute(&work)]),
            ..Side::default()
        };
        let writing = files(allow, vec![]);
        for (held, writes) in [(reading(&work), false), (writing, true)] {
            let stack = stack([grant(None, Some(held))]);
            assert!(stack.read(&Baseline::default(), &file).is_ok());
            assert_eq!(stack.write(&Baseline::default(), &file).is_ok(), writes);
        }
    }

    /// An enclosing grant's run places are readable by a nested restriction;
    /// a nested grant's own are not made readable for those beneath it.
    #[test]
    fn pairing_looks_down_the_stack() {
        let running = || grant(Some(runs(&Tree::nowhere().path("/x/prog"))), None);
        let reads_nothing = || grant(None, Some(no_files()));
        let runs_nothing = || grant(Some(vec![]), None);
        for (layers, readable) in [
            (vec![running(), reads_nothing()], true),
            (vec![running(), reads_nothing(), runs_nothing()], true),
            (vec![reads_nothing(), running()], false),
        ] {
            let read = stack(layers.clone()).read(&Baseline::default(), &at("/x/prog"));
            assert_eq!(read.is_ok(), readable, "{layers:?}");
        }
    }

    /// `root` read but for the `denied` names of it.
    fn reading_all_but(root: &Path, denied: &[&str]) -> GrantStack {
        let deny = denied.iter().map(|name| absolute(root.join(name)));
        let mut held = reading(root);
        held.deny.read = listed(deny);
        stack([grant(None, Some(held))])
    }

    /// A walk failing under a denied name is refused, not reported absent,
    /// whichever kind `locate` walks to; under an allowance the failure
    /// is the walk's.
    #[test]
    fn locate_refuses_a_denied_name_that_names_nothing() {
        fn told<H: Handle>(grants: &GrantStack, at: &LexicalPath) -> Option<LocateError> {
            grants.locate::<Reading, H>(&Baseline::default(), at).err()
        }
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("secret")).unwrap();
        let grants = reading_all_but(tmp.path(), &["secret"]);
        for locate in [told::<Located>, told::<Dir>] {
            let locate = |name| {
                locate(
                    &grants,
                    &LexicalPath::absolute(&tmp.path().join(name)).unwrap(),
                )
            };
            for name in ["secret/gone", "secret/gone/f"] {
                let denied = locate(name);
                assert!(
                    matches!(denied, Some(LocateError::Refused(_))),
                    "{name}: {denied:?}"
                );
            }
            let open = locate("gone/f");
            assert!(
                matches!(&open, Some(LocateError::Io(e)) if e.kind() == io::ErrorKind::NotFound),
                "{open:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn judge_failure_exempts_direct_discard_and_judges_parent_traversals() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/work/", "/secret/"]);
        let link = tree.path("/work/l");
        link_dir(&tree.path("/secret/missing"), &link);
        let depth = tree.root().components().count() - 1;
        let ups: PathBuf = std::iter::repeat_n("..", depth + 2).collect();
        let indirect = LexicalPath::absolute(&link.join(ups).join("dev/null")).unwrap();
        let direct = LexicalPath::absolute_str("/dev/null").unwrap();
        assert!(!indirect.is_direct_discard());

        let grants = reading_all_but(tree.root(), &["secret"]);
        let judged = |at| {
            let gone = io::Error::from(io::ErrorKind::NotFound);
            grants.judge_failure(&Baseline::default(), FsOp::Read, at, &gone)
        };
        assert!(judged(&direct).is_ok());
        assert!(matches!(judged(&indirect), Err(LocateError::Refused(_))));
    }

    /// The region `root` is read through, and `root` held under it.
    fn listing(root: &Path, denied: &[&str]) -> (ReadRegion, Dir<Reading>) {
        let region = reading_all_but(root, denied).read_region(&Baseline::default());
        let held = crate::path::walk_dir(&LexicalPath::absolute(root).unwrap()).unwrap();
        let Ok(held) = region.judge(held) else {
            panic!("the root is readable");
        };
        (region, held)
    }

    /// A listing is judged by what it saw of each entry; an entry it could not
    /// state, gone since the names were read, has only its position.
    #[test]
    fn a_listing_is_judged_by_what_it_saw_and_an_entry_gone_by_its_position() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/ok", "/secret/", "/gone", "/secret-gone"]);
        let (region, dir) = listing(tree.root(), &["secret", "secret-gone"]);
        let secret = LexicalPath::absolute(&tree.path("/secret")).unwrap();
        assert!(matches!(
            region.judge(crate::path::walk_dir(&secret).unwrap()),
            Err(Withheld::Excluded { .. })
        ));
        let entries = dir.read_dir().unwrap();
        for gone in ["/gone", "/secret-gone"] {
            std::fs::remove_file(tree.path(gone)).unwrap();
        }
        let judged: Vec<_> = entries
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

    /// Under any grant that restricts, a walk opens no process's memory, by
    /// whatever link it finds it, though no layer speaks of files.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_region_under_a_restriction_reads_no_process_memory() {
        let tmp = tempfile::tempdir().unwrap();
        link_dir(Path::new("/proc/self/mem"), &tmp.path().join(".ignore"));
        let offline = Grant {
            deny: Side {
                net: Some(vec![crate::authority::grant::value::Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        };
        for (grants, reads) in [(GrantStack::root(), true), (stack([layer(offline)]), false)] {
            let region = grants.read_region(&Baseline::default());
            let judged = region.judge(located(tmp.path().join(".ignore")));
            assert_eq!(judged.is_ok(), reads, "{grants:?}");
        }
    }

    /// The listing keeps names, not old identities: a replacement hard link
    /// to an excluded object must not inherit the listed name's old verdict.
    #[test]
    fn a_listing_judges_the_object_present_when_its_entry_is_reached() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/ok", "/secret"]);
        let (region, dir) = listing(tree.root(), &["secret"]);
        let mut entries = dir.read_dir().unwrap();
        std::fs::remove_file(tree.path("/ok")).unwrap();
        std::fs::hard_link(tree.path("/secret"), tree.path("/ok")).unwrap();

        let entry = entries.next().unwrap();
        assert_eq!(entry.name().as_os_str(), "ok");
        assert!(entry.listed().is_some());
        assert!(!region.admits(&entry));
    }

    #[test]
    fn any_is_the_unit_of_the_meet_of_writes() {
        let tree = Tree::nowhere();
        let writes = |write, deny| {
            let allow = Side {
                write: listed([absolute(tree.path(write))]),
                ..Side::default()
            };
            grant(None, Some(files(allow, vec![absolute(tree.path(deny))])))
        };
        let write = |grants: &GrantStack| region(grants, FsOp::Write, &Baseline::default());
        let exec = grant(Some(runs(&tree.path("/w/run"))), None);
        assert_eq!(write(&stack([exec.clone()])), any());

        let grants = stack([
            writes("/w", "/w/sub/secret"),
            exec,
            writes("/w/sub", "/private"),
        ]);
        let denies = [lit("/w/sub/secret"), lit("/private")];
        assert_eq!(write(&grants), table(&[lit("/w/sub")], &denies));

        let empty = stack([grant(None, Some(no_files()))]);
        assert_eq!(write(&grants.meet(empty)), table(&[], &denies));
    }

    /// Whether `grants` read `target`, the in-process guard and the sandbox
    /// projection agreeing.
    #[track_caller]
    fn reads(grants: &GrantStack, target: &Path) -> bool {
        use crate::authority::sandbox::SandboxProjection;
        let (baseline, target) = (Baseline::default(), trace(target));
        let guard = grants.admits_fs(&baseline, FsOp::Read, &target);
        let projection = SandboxProjection::of(grants, &baseline, None).unwrap();
        let lists = projection.fs.lists().expect("fs restricted");
        let projected = FsRules::new(
            lists.read.iter().cloned(),
            lists.denied(FsOp::Read).cloned(),
        );
        assert_eq!(permits(&projected, &target), guard);
        guard
    }

    #[test]
    fn grant_stack_meet_denies_cross_chain_exec_to_fs_widening_in_both_directions() {
        let secret = Tree::nowhere().path("/secret");
        let exec = grant(Some(runs(&secret)), None);
        let fs = grant(None, Some(no_files()));
        // Within one chain, an outer exec allowance feeds an inner fs layer.
        assert!(reads(&stack([exec.clone(), fs.clone()]), &secret));
        let [exec, fs] = [exec, fs].map(|layer| GrantStack::of_chain(vec![vec![layer]]));
        assert!(!reads(&exec.clone().meet(fs.clone()), &secret));
        assert!(!reads(&fs.meet(exec), &secret));
    }

    #[test]
    fn slice_from_preserves_birth_vs_rebirth_equivalence() {
        let tree = Tree::nowhere();
        let [work, sub, file] = ["/work", "/work/sub", "/work/sub/f"].map(|p| tree.path(p));
        let [tool, secret] = ["/opt/tool", "/secret"].map(|p| tree.path(p));

        // An exec seed in the narrowing grants no read across the cut.
        let empty_exec = || grant(Some(vec![]), None);
        let birth = stack([empty_exec(), grant(Some(runs(&secret)), Some(no_files()))]);
        assert!(!reads(&birth, &secret));
        let reborn = stack([empty_exec()]).meet(birth.slice_from(2));
        assert!(!reads(&reborn, &secret));

        // A helper keeps its reads under the same ceiling, and loses the
        // exec-implied one under a ceiling that withdraws the exec.
        let same = grant(Some(runs(&tool)), Some(reading(&work)));
        let birth = stack([same.clone(), grant(None, Some(reading(&sub)))]);
        let seen = |g: &GrantStack| [&tool, &file].map(|path| reads(g, path));
        assert_eq!(seen(&birth), [true, true]);
        let recorded = birth.slice_from(2);
        assert_eq!(seen(&stack([same]).meet(recorded.clone())), [true, true]);
        let withdrawn = grant(Some(vec![]), Some(reading(&work)));
        assert_eq!(seen(&stack([withdrawn]).meet(recorded)), [false, true]);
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
}
