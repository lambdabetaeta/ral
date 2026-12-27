//! Enforce restricted exec. On a host, also scope signals and abstract Unix
//! sockets where supported; in a guest the jail scopes them. The parent builds
//! the ruleset with no-follow handles. The payload enters it after any bwrap
//! mounts, which a Landlock filesystem domain would forbid.
//!
//! Name vetoes never walk beneath an every-program table and stop where the
//! payload can write or make writable. [`expand`] admits a directory whole only
//! outside exclusions and masks and after proving any walked subtree clean.
//! An unsearched directory is walked only in the table's other directories.
//! Rules follow inode ancestry, so directory admissions are mapped to bind roots.
//!
//! ABI 9 also restricts pathname socket connections: only stated filesystem
//! writes admit outside sockets; unrestricted filesystem access admits none.

use super::super::launch::refused as launch_refused;
use super::super::warrant::{FdPlan, FdSlot};
use super::Shown;
use super::shown::{leaf_fd, open_dir_nofollow, open_nofollow};
use crate::authority::policy::{ExecDeny, FsAllow, FsOp, KernelRules, Subject};
use crate::authority::sandbox::{ExecProjection, FsProjection};
use crate::data::datum::Datum;
use crate::error::Error;
use crate::fact::{
    KernelFeatureFailure, LaunchFailure, OsFailure, ParcelRole, RulesetFailure, UnavailableFailure,
};
use crate::path::{
    Dir, ExclusionEvidence, Installing, Kind, LeafMode, Located, Object, ObjectId, RealPath,
    mutable_by,
};
use crate::process::landlock::{Rights, Ruleset, Scoped};
use crate::site::{Silent, site};
use libc::c_uint;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::LazyLock;

/// `LANDLOCK_CREATE_RULESET_VERSION` in the UAPI; not exported by `libc`.
const CREATE_RULESET_VERSION: c_uint = 1;

/// A Landlock ABI level, as `landlock_create_ruleset` reports it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Abi(u32);

impl Abi {
    /// `LANDLOCK_ACCESS_FS_EXECUTE`, Linux 5.13: Landlock's first ABI.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) const EXEC: Self = Self(1);
    /// `LANDLOCK_ACCESS_FS_REFER`, Linux 5.19.
    pub(crate) const REFER: Self = Self(2);
    /// `LANDLOCK_SCOPE_*`, Linux 6.12.
    pub(crate) const SCOPES: Self = Self(6);
    /// `LANDLOCK_ACCESS_FS_RESOLVE_UNIX`, Linux 7.1.
    pub(crate) const RESOLVE_UNIX: Self = Self(9);

    #[cfg(test)]
    pub(crate) const fn level(self) -> u32 {
        self.0
    }
}

/// Minimum ABI for restricted exec. [`plan`] refuses it without Landlock.
#[cfg(any(test, feature = "test-util"))]
pub(crate) const BASELINE_ABI: u32 = Abi::EXEC.0;

impl fmt::Display for Abi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What the version probe answered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Landlock {
    /// Not built in (`ENOSYS`) or absent from the boot LSM list (`EOPNOTSUPP`).
    Absent,
    At(Abi),
    /// Any other errno fails planning, including for unrestricted exec.
    Unprobed(i32),
}

impl Landlock {
    /// Query the running kernel's Landlock ABI.
    pub(crate) fn probe() -> Self {
        static PROBED: LazyLock<Landlock> = LazyLock::new(|| {
            // SAFETY: the version query takes a null attr and a zero size.
            let level = unsafe {
                site!(
                    Silent::LandlockVersion,
                    libc::syscall(
                        libc::SYS_landlock_create_ruleset,
                        std::ptr::null::<libc::c_void>(),
                        0usize,
                        CREATE_RULESET_VERSION,
                    )
                )
            };
            let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            classify(level, errno)
        });
        *PROBED
    }
}

fn classify(level: libc::c_long, errno: i32) -> Landlock {
    match u32::try_from(level) {
        Ok(level) => Landlock::At(Abi(level)),
        Err(_) if errno == libc::ENOSYS || errno == libc::EOPNOTSUPP => Landlock::Absent,
        Err(_) => Landlock::Unprobed(errno),
    }
}

#[cfg(any(test, feature = "test-util"))]
pub(crate) fn probe_abi() -> Result<u32, i32> {
    match Landlock::probe() {
        Landlock::Absent => Ok(0),
        Landlock::At(Abi(level)) => Ok(level),
        Landlock::Unprobed(errno) => Err(errno),
    }
}

impl fmt::Display for Landlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => write!(
                f,
                "this kernel has no Landlock (not built in, or absent from the boot LSM list)"
            ),
            Self::At(abi) => write!(f, "this kernel's Landlock is ABI {abi}"),
            Self::Unprobed(errno) => write!(
                f,
                "the Landlock version probe failed: {}, which is not a kernel without it",
                io::Error::from_raw_os_error(*errno)
            ),
        }
    }
}

pub(crate) const RENDERS_EXEC: bool = true;

/// The inherited ruleset slot and whether to add `Refer` on the payload's
/// mount root before entering it.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub(crate) struct Landlocked {
    pub(crate) refer_root: bool,
    pub(crate) at: FdSlot,
}

impl Landlocked {
    /// Abort setup if entering the promised ruleset fails.
    pub(crate) fn enter(&self) -> Result<(), RulesetFailure> {
        let at = self.at;
        let ruleset = Ruleset::adopt(
            at.take()
                .ok_or_else(|| RulesetFailure::MissingFd(at.fd()))?,
        );
        if self.refer_root {
            let root = open_dir_nofollow(&RealPath::universal())
                .map_err(RulesetFailure::Open)?
                .ok_or(RulesetFailure::MissingRoot)?;
            ruleset
                .admit(root.as_fd(), Rights::REFER)
                .map_err(|e| admit_failure("/", &e))?;
        }
        let restrict_failure = |e| RulesetFailure::Restrict(OsFailure::from(&e));
        let on: libc::c_ulong = 1;
        let off: libc::c_ulong = 0;
        // SAFETY: prctl only sets this thread's no-new-privileges bit.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, off, off, off) } != 0 {
            return Err(restrict_failure(io::Error::last_os_error()));
        }
        ruleset.restrict_self().map_err(restrict_failure)
    }
}

pub(in crate::authority::sandbox) fn admits_every(table: &KernelRules) -> bool {
    table.supports(Subject::Dir(crate::path::Subject::Everywhere))
}

/// An every-program table with only name vetoes needs no exec rules.
fn kernel_table(exec: &ExecProjection) -> Option<&KernelRules> {
    let ExecProjection::Restricted(table) = exec else {
        return None;
    };
    let bare = admits_every(table)
        && table
            .denies()
            .all(|scope| matches!(scope, ExecDeny::Name(_)));
    (!bare).then_some(table)
}

/// The rights and scopes this view needs on the probed kernel.
/// `None` where there is nothing to enter.
///
/// # Errors
/// A failed probe on any projection, or restricted exec without Landlock.
fn plan(
    exec: &ExecProjection,
    landlock: Landlock,
    view: View<'_>,
) -> Result<Option<(Rights, Scoped)>, Error> {
    let restricted = kernel_table(exec).is_some();
    let abi = match landlock {
        Landlock::At(abi) => abi,
        Landlock::Absent if !restricted => return Ok(None),
        Landlock::Absent => {
            return Err(launch_refused(LaunchFailure::Unavailable(
                UnavailableFailure::Kernel(KernelFeatureFailure::LandlockAbsent),
            )));
        }
        Landlock::Unprobed(errno) => {
            return Err(launch_refused(LaunchFailure::Unavailable(
                UnavailableFailure::Kernel(KernelFeatureFailure::LandlockProbe(OsFailure::from(
                    &io::Error::from_raw_os_error(errno),
                ))),
            )));
        }
    };
    let when = |condition, rights| if condition { rights } else { Rights::NONE };
    let fs =
        when(restricted, Rights::EXECUTE) | when(abi >= Abi::RESOLVE_UNIX, Rights::RESOLVE_UNIX);
    let scoped = if abi >= Abi::SCOPES && matches!(view, View::Wrapper { .. }) {
        Scoped::ABSTRACT_UNIX_AND_SIGNAL
    } else {
        Scoped::NONE
    };
    let enter = fs != Rights::NONE || scoped != Scoped::NONE;
    // Even a scope-only layer would deny REFER when stacked with fs rights.
    let handled = fs | when(enter && abi >= Abi::REFER, Rights::REFER);
    Ok(enter.then_some((handled, scoped)))
}

/// The tree a payload's `execve` resolves in. The payload has ral's euid.
#[derive(Clone, Copy)]
pub(crate) enum View<'a> {
    /// A bwrap envelope: its bind roots and scratch masks.
    Wrapper {
        shown: &'a Shown,
        /// Rendered writes and their aliases; `None` for unrestricted fs.
        writes: Option<&'a [Object]>,
    },
    /// A guest's own tree from `/`, masking nothing.
    #[cfg(seccomp)]
    Guest,
}

impl View<'_> {
    fn roots(self) -> Vec<RealPath> {
        match self {
            Self::Wrapper { shown, .. } => shown.roots.clone(),
            #[cfg(seccomp)]
            Self::Guest => vec![RealPath::universal()],
        }
    }

    fn masks(self) -> Vec<RealPath> {
        match self {
            Self::Wrapper { shown, .. } => shown.scratch(),
            #[cfg(seccomp)]
            Self::Guest => Vec::new(),
        }
    }

    fn may_write(self, d: &Dir<Installing>) -> io::Result<bool> {
        if let Self::Wrapper {
            writes: Some(writes),
            ..
        } = self
            && !writes
                .iter()
                .flat_map(Object::names)
                .any(|w| w.holds_position(d.real()))
        {
            return Ok(false);
        }
        mutable_by(d.as_fd(), rustix::process::geteuid().as_raw())
    }
}

/// Lend the ruleset descriptor in `fds` when the payload must enter one.
/// Directory admissions use the view's roots and respect its masks.
///
/// # Errors
/// As [`plan`]; a ruleset or rule the kernel refuses; an admit that cannot be
/// opened, or that a symlink has replaced since the grant was frozen, or a
/// lend the descriptor limit refuses.
pub(crate) fn build(
    exec: &ExecProjection,
    unsearched: &[RealPath],
    fs: &FsProjection,
    view: View<'_>,
    landlock: Landlock,
    fds: &mut FdPlan,
) -> Result<Option<Landlocked>, Error> {
    let Some((handled, scoped)) = plan(exec, landlock, view)? else {
        return Ok(None);
    };
    let ruleset = Ruleset::create(handled, scoped)
        .map_err(|e| refused(RulesetFailure::Create(OsFailure::from(&e))))?;
    if let Some(table) = kernel_table(exec) {
        admit_exec(&ruleset, table, unsearched, view).map_err(refused)?;
    }
    if handled.contains(Rights::RESOLVE_UNIX) {
        admit_sockets(fs, view, &mut |_, fd| {
            ruleset.admit(fd, Rights::RESOLVE_UNIX)
        })
        .map_err(refused)?;
    }
    Ok(Some(Landlocked {
        refer_root: handled.contains(Rights::REFER),
        at: fds
            .lend(ruleset.as_fd(), ParcelRole::Ruleset)
            .map_err(|e| launch_refused(LaunchFailure::Parcel(e)))?,
    }))
}

/// `e` as the launch's refusal.
fn refused(e: RulesetFailure) -> Error {
    launch_refused(LaunchFailure::Ruleset(e))
}

fn admit_failure(name: &(impl fmt::Display + ?Sized), source: &io::Error) -> RulesetFailure {
    RulesetFailure::Admit {
        name: name.to_string(),
        cause: Box::new(crate::io::failure(source)),
    }
}

/// Receives each admitted object's position and descriptor.
type Sink<'a> = dyn FnMut(&RealPath, BorrowedFd<'_>) -> io::Result<()> + 'a;

/// `held`, at `at`, into `sink`.
fn admit_leaf(
    held: &Located<Installing>,
    at: &RealPath,
    sink: &mut Sink<'_>,
) -> Result<(), RulesetFailure> {
    let fd = leaf_fd(held).map_err(|e| admit_failure(at, &e))?;
    sink(at, fd).map_err(|e| admit_failure(at, &e))
}

/// Stated writes alone admit sockets.  Skip writes overlapping a deny that no
/// mount hides a socket from, as a Landlock directory rule cannot subtract it: a
/// write denial under bwrap, whose read-only bind lets it be connected to, and
/// every denial in a guest.
fn admit_sockets(
    fs: &FsProjection,
    view: View<'_>,
    sink: &mut Sink<'_>,
) -> Result<(), RulesetFailure> {
    let Some(lists) = fs.lists() else {
        return Ok(());
    };
    let root = RealPath::universal();
    let writes: BTreeSet<_> = lists
        .write
        .iter()
        .filter_map(|allow| match allow {
            FsAllow::Prefix(prefix) => Some(prefix.real.real().unwrap_or(&root)),
            FsAllow::RunPlace(_) => None,
        })
        .collect();
    let denied: Vec<RealPath> = (lists.exclusion_positions().into_iter())
        .filter(|&(from, _)| from == FsOp::Write || !matches!(view, View::Wrapper { .. }))
        .map(|(_, at)| at)
        .collect();
    let mut dirs = Vec::new();
    for path in writes {
        if denied.iter().any(|deny| path.overlaps_folded(deny)) {
            continue;
        }
        let Some(held) = open_nofollow(path).map_err(RulesetFailure::Open)? else {
            continue;
        };
        if held.trace().kind() == Some(Kind::Dir) {
            dirs.push(path.clone());
        } else {
            admit_leaf(&held, path, sink)?;
        }
    }
    for path in lowered(dirs, &view.roots()) {
        let Some(held) = open_nofollow(&path).map_err(RulesetFailure::Open)? else {
            continue;
        };
        admit_leaf(&held, &path, sink)?;
    }
    Ok(())
}

/// Every live file as itself, and every live directory lowered onto the
/// view's roots, less what the table excludes beneath it.
fn admit_exec(
    ruleset: &Ruleset,
    table: &KernelRules,
    unsearched: &[RealPath],
    view: View<'_>,
) -> Result<(), RulesetFailure> {
    let sink = &mut |_: &RealPath, fd: BorrowedFd<'_>| ruleset.admit(fd, Rights::EXECUTE);
    admit_files(table, sink)?;
    expand(table, unsearched, view, &vetoes_walk(table, view), sink)
}

/// Each file `table` allows, as itself, into `sink`.
fn admit_files(table: &KernelRules, sink: &mut Sink<'_>) -> Result<(), RulesetFailure> {
    for file in table.allowed_files() {
        let Some(held) = open_nofollow(file).map_err(RulesetFailure::Open)? else {
            continue;
        };
        // File admissions must still resolve to files.
        if held.trace().kind() == Some(Kind::Dir)
            || !table
                .evidence(Subject::Program(crate::path::Subject::Access(held.trace())))
                .permits()
        {
            continue;
        }
        admit_leaf(&held, file, sink)?;
    }
    Ok(())
}

fn vetoes_walk<'a>(
    table: &KernelRules,
    view: View<'a>,
) -> impl Fn(&Dir<Installing>) -> io::Result<bool> + 'a {
    let vetoes =
        !admits_every(table) && table.denies().any(|deny| matches!(deny, ExecDeny::Name(_)));
    move |d| {
        if vetoes {
            view.may_write(d).map(|writable| !writable)
        } else {
            Ok(false)
        }
    }
}

/// Admit `dir` if a bind exposes its inode as an ancestor. Also admit each
/// bind rooted within `dir`, since aliases and sub-binds can omit that inode.
/// `Any` uses `/` and includes every bind root.
fn lowered(dirs: impl IntoIterator<Item = RealPath>, roots: &[RealPath]) -> BTreeSet<RealPath> {
    dirs.into_iter()
        .flat_map(|dir| {
            let at = roots.iter().any(|root| root.contains(&dir));
            let inside: Vec<_> = (roots.iter())
                .filter(|root| dir.contains(root))
                .cloned()
                .collect();
            at.then_some(dir).into_iter().chain(inside)
        })
        .collect()
}

/// Expand permitted roots containing exclusions. Skip excluded directories;
/// independent allowances below them are processed as roots. Also exclude
/// scratch mounts from ancestor rules: the payload can `chmod` them writable.
fn expand(
    table: &KernelRules,
    unsearched: &[RealPath],
    view: View<'_>,
    walks: &dyn Fn(&Dir<Installing>) -> io::Result<bool>,
    sink: &mut Sink<'_>,
) -> Result<(), RulesetFailure> {
    let mut holding = BTreeSet::new();
    for deny in table.denies() {
        let (ExecDeny::Dir(path) | ExecDeny::File(path)) = deny else {
            continue;
        };
        for trace in path.real.evidence().map(ExclusionEvidence::trace) {
            let mut ids = trace.spine_ids();
            if trace.leaf_id().is_some() {
                ids.next_back();
            }
            holding.extend(ids);
        }
    }
    let mut walk = Walk {
        table,
        unsearched,
        searched: (table.allowed_dirs())
            .filter(|dir| !unsearched.contains(dir))
            .collect(),
        walks,
        masks: &view.masks(),
        sink,
        holding,
        proofs: BTreeMap::new(),
        spine: Vec::new(),
    };
    let dirs = table
        .allowed_dirs()
        .chain(table.supports(Subject::Any).then(RealPath::universal));
    for root in lowered(dirs, &view.roots()) {
        match open_nofollow(&root)
            .map_err(RulesetFailure::Open)?
            .map(Located::into_dir)
        {
            Some(Ok(dir)) => walk.dir(&dir)?,
            Some(Err(file)) => walk.file(&file)?,
            None => {}
        }
    }
    Ok(())
}

/// Folded positions may require conservative listing around an exclusion or mask.
fn listed(table: &KernelRules, masks: &[RealPath], d: &RealPath) -> bool {
    let masked = masks.iter().any(|m| d.contains_folded(m) && !m.contains(d));
    masked
        || table.denies().any(|scope| match scope {
            ExecDeny::Dir(p) | ExecDeny::File(p) => (p.real.evidence())
                .map(|hold| hold.trace().real())
                .any(|p| d.contains_folded(p) && !p.contains_folded(d)),
            ExecDeny::Name(_) | ExecDeny::Bundled => false,
        })
}

/// Expansion opens no-follow handles relative to held parents.
struct Walk<'w> {
    table: &'w KernelRules,
    unsearched: &'w [RealPath],
    // The table's other directories, where names are looked for.
    searched: Vec<RealPath>,
    walks: &'w dyn Fn(&Dir<Installing>) -> io::Result<bool>,
    masks: &'w [RealPath],
    sink: &'w mut Sink<'w>,
    holding: BTreeSet<ObjectId>,
    // A Landlock rule attaches to the inode, not its position.
    proofs: BTreeMap<ObjectId, bool>,
    // A bind mount can lead back to a directory already on the traversal.
    spine: Vec<ObjectId>,
}

impl Walk<'_> {
    /// Judge the position and inode; list every exclusion-holding directory.
    fn dir(&mut self, d: &Dir<Installing>) -> Result<(), RulesetFailure> {
        let at = crate::path::Subject::Access(d.trace());
        let id = d.trace().last_id();
        let masked = self.masks.iter().any(|m| m.contains(d.real()));
        if masked || !self.table.evidence(Subject::Dir(at)).permits() {
            return Ok(());
        }
        if self.whole(d) {
            return self.admit(d.real(), d.as_fd());
        }
        if self.spine.contains(&id) {
            return Ok(());
        }
        self.spine.push(id);
        let result = self.list(d);
        self.spine.pop();
        result
    }

    fn whole(&mut self, d: &Dir<Installing>) -> bool {
        !self.holding.contains(&d.trace().last_id())
            && !listed(self.table, self.masks, d.real())
            && self.vetoes_clear(d)
    }

    fn vetoes_clear(&mut self, d: &Dir<Installing>) -> bool {
        let holds = |dirs: &[RealPath]| dirs.iter().any(|at| at.contains(d.real()));
        match (self.walks)(d) {
            Ok(false) => true,
            Ok(true) if holds(self.unsearched) && !holds(&self.searched) => {
                !self.searched.iter().any(|at| d.real().contains(at))
            }
            Ok(true) => self.clean(d),
            Err(_) => false,
        }
    }

    fn clean(&mut self, d: &Dir<Installing>) -> bool {
        let id = d.trace().last_id();
        if self.spine.contains(&id) {
            return false;
        }
        if let Some(&clean) = self.proofs.get(&id) {
            return clean;
        }
        self.spine.push(id);
        let table = self.table;
        let clean = d.kinds().is_ok_and(|entries| {
            entries.into_iter().all(|(name, kind)| {
                let allows_name = || {
                    !crate::path::utf8(name.as_os_str().as_ref()).is_ok_and(|name| {
                        table
                            .denies()
                            .any(|deny| matches!(deny, ExecDeny::Name(veto) if veto.refuses(name)))
                    })
                };
                match kind {
                    Some(Kind::File) => allows_name(),
                    Some(Kind::Dir) => d
                        .open_dir(&name)
                        .is_ok_and(|child| self.vetoes_clear(&child)),
                    Some(Kind::Symlink | Kind::Other) => true,
                    None => d.locate(&name, LeafMode::NoFollow).is_ok_and(|child| {
                        match child.into_dir() {
                            Ok(child) => self.vetoes_clear(&child),
                            Err(child) => match child.trace().kind() {
                                Some(Kind::File) => allows_name(),
                                Some(Kind::Symlink | Kind::Other) => true,
                                None | Some(Kind::Dir) => false,
                            },
                        }
                    }),
                }
            })
        });
        self.spine.pop();
        self.proofs.insert(id, clean);
        clean
    }

    /// Admit a regular file only where its position and inode permit it.
    fn file(&mut self, f: &Located<Installing>) -> Result<(), RulesetFailure> {
        let at = crate::path::Subject::Access(f.trace());
        if f.trace().kind() != Some(Kind::File)
            || !self.table.evidence(Subject::Program(at)).permits()
        {
            return Ok(());
        }
        admit_leaf(f, f.real(), self.sink)
    }

    /// Check each entry and skip symlinks. Rules attach to the admitted inode.
    fn list(&mut self, d: &Dir<Installing>) -> Result<(), RulesetFailure> {
        let Some(entries) = reached(d.kinds(), d.real())? else {
            return Ok(());
        };
        for (name, kind) in entries {
            match kind {
                Some(Kind::Dir) => {
                    if let Some(child) = reached(d.open_dir(&name), &d.real().child(&name))? {
                        self.dir(&child)?;
                    }
                }
                Some(Kind::File) | None => {
                    let child = d.locate(&name, LeafMode::NoFollow);
                    let Some(child) = reached(child, &d.real().child(&name))? else {
                        continue;
                    };
                    match child.into_dir() {
                        Ok(child) if kind.is_none() => self.dir(&child)?,
                        Err(child) => self.file(&child)?,
                        Ok(_) => {}
                    }
                }
                Some(Kind::Symlink | Kind::Other) => {}
            }
        }
        Ok(())
    }

    /// A directory with its hierarchy, or a file as itself.
    fn admit(&mut self, path: &RealPath, fd: BorrowedFd<'_>) -> Result<(), RulesetFailure> {
        (self.sink)(path, fd).map_err(|source| admit_failure(path, &source))
    }
}

/// Skip vanished, replaced, or unreadable entries without admitting them.
fn reached<T>(opened: io::Result<T>, at: &RealPath) -> Result<Option<T>, RulesetFailure> {
    use io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    match opened {
        Ok(object) => Ok(Some(object)),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory | PermissionDenied) => Ok(None),
        Err(e) => Err(admit_failure(at, &e)),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
