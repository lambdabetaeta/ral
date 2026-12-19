//! Enforce restricted exec. On a host, also scope signals and abstract Unix
//! sockets where supported; in a guest the jail scopes them. The parent builds
//! the ruleset with no-follow handles. The payload enters it after any bwrap
//! mounts, which a Landlock filesystem domain would forbid.
//!
//! Name vetoes never walk beneath an every-program table and stop where the
//! payload can write or make writable. [`expand`] admits a directory whole only
//! outside exclusions and masks and after proving any walked subtree clean.
//! Rules follow inode ancestry, so directory admissions are mapped to bind roots.
//!
//! ABI 9 also restricts pathname socket connections: only stated filesystem
//! writes admit outside sockets; unrestricted filesystem access admits none.

use super::super::launch::refused as launch_refused;
use super::super::warrant::{FdPlan, FdSlot};
use super::Shown;
use super::shown::{leaf_fd, open_dir_nofollow, open_nofollow};
use crate::authority::policy::{ExecDeny, KernelRules, Subject};
use crate::authority::sandbox::{ExecProjection, RenderedFs};
use crate::error::Error;
use crate::fact::{
    KernelFeatureFailure, LaunchFailure, OsFailure, ParcelRole, RulesetFailure, UnavailableFailure,
};
use crate::path::{
    Dir, ExclusionEvidence, Installing, Kind, LeafMode, Located, Object, ObjectId, RealPath,
    mutable_by,
};
use crate::site::{Silent, site};
use libc::{c_int, c_uint};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::sync::LazyLock;

/// `LANDLOCK_CREATE_RULESET_VERSION` in the UAPI; not exported by `libc`.
const CREATE_RULESET_VERSION: c_uint = 1;
/// `LANDLOCK_RULE_PATH_BENEATH`.
const RULE_PATH_BENEATH: c_uint = 1;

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

/// `struct landlock_ruleset_attr` at ABI 6; older kernels accept its zero
/// tail.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`, packed in the UAPI.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: c_int,
}

/// A set of `LANDLOCK_ACCESS_FS_*` rights.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Rights(u64);

impl Rights {
    const NONE: Self = Self(0);
    pub(crate) const EXECUTE: Self = Self(1 << 0);
    pub(crate) const REFER: Self = Self(1 << 13);
    /// `LANDLOCK_ACCESS_FS_RESOLVE_UNIX`, Linux 7.1.
    pub(crate) const RESOLVE_UNIX: Self = Self(1 << 16);

    fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Rights {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// A set of `LANDLOCK_SCOPE_*` scopes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Scoped(u64);

impl Scoped {
    const NONE: Self = Self(0);
    /// `ABSTRACT_UNIX_SOCKET | SIGNAL`: without `--unshare-net` the abstract
    /// namespace is the host's, and a socket there reaches a daemon acting
    /// with the user's authority.
    pub(crate) const ENVELOPE: Self = Self(1 | 1 << 1);
}

/// A ruleset not yet entered: built by the parent, entered by the payload.
struct Ruleset(OwnedFd);

impl Ruleset {
    fn create(handled: Rights, scoped: Scoped) -> io::Result<Self> {
        let attr = RulesetAttr {
            handled_access_fs: handled.0,
            handled_access_net: 0,
            scoped: scoped.0,
        };
        // SAFETY: `attr` is a live `landlock_ruleset_attr` of the size passed.
        let fd = unsafe {
            site!(
                Silent::LandlockCreate,
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    &raw const attr,
                    size_of::<RulesetAttr>(),
                    0 as c_uint,
                )
            )
        };
        match c_int::try_from(fd) {
            // SAFETY: a fresh descriptor the kernel just returned to us alone.
            Ok(fd) if fd >= 0 => Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) })),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// `rights` on `object` and, for a directory, everything beneath it.
    fn admit(&self, object: BorrowedFd<'_>, rights: Rights) -> io::Result<()> {
        let attr = PathBeneathAttr {
            allowed_access: rights.0,
            parent_fd: object.as_raw_fd(),
        };
        // SAFETY: `attr` is a live `landlock_path_beneath_attr`; both fds are open.
        let added = unsafe {
            site!(
                Silent::LandlockAdmit,
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    self.0.as_raw_fd(),
                    RULE_PATH_BENEATH,
                    &raw const attr,
                    0 as c_uint,
                )
            )
        };
        if added == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Confine this process and everything it execs; the descriptor closes.
    fn restrict_self(self) -> Result<(), RulesetFailure> {
        let off = 0 as libc::c_ulong;
        // SAFETY: `prctl` and the syscall touch only this process's own state.
        let restricted = unsafe {
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1 as libc::c_ulong, off, off, off) == 0
                && site!(
                    Silent::LandlockRestrict,
                    libc::syscall(
                        libc::SYS_landlock_restrict_self,
                        self.0.as_raw_fd(),
                        0 as c_uint,
                    )
                ) == 0
        };
        if restricted {
            Ok(())
        } else {
            Err(RulesetFailure::Restrict(OsFailure::from(
                &io::Error::last_os_error(),
            )))
        }
    }
}

impl AsFd for Ruleset {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// The inherited ruleset slot and whether to add `Refer` on the payload's
/// mount root before entering it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Landlocked {
    pub(crate) refer_root: bool,
    pub(crate) at: FdSlot,
}

impl Landlocked {
    /// Abort setup if entering the promised ruleset fails.
    pub(crate) fn enter(&self) -> Result<(), RulesetFailure> {
        let at = self.at;
        let ruleset = Ruleset(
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
        ruleset.restrict_self()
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

/// The rights a ruleset handles and the scopes it sets, for what a kernel at
/// `landlock` can hold of `exec`; `None` where there is nothing to enter.
///
/// # Errors
/// A failed probe on any projection, or restricted exec without Landlock.
fn plan(exec: &ExecProjection, landlock: Landlock) -> Result<Option<(Rights, Scoped)>, Error> {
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
    let handled = fs | when(fs != Rights::NONE && abi >= Abi::REFER, Rights::REFER);
    let scoped = if abi >= Abi::SCOPES {
        Scoped::ENVELOPE
    } else {
        Scoped::NONE
    };
    Ok((handled != Rights::NONE || scoped != Scoped::NONE).then_some((handled, scoped)))
}

/// The tree a payload's `execve` resolves in, and the uid that writes it.
#[derive(Clone, Copy)]
pub(crate) enum View<'a> {
    /// A bwrap envelope: its bind roots and scratch masks; the payload is ral's euid.
    Wrapper(&'a Shown),
    /// A guest's own tree from `/`, masking nothing; the payload is `GUEST_ID`.
    #[cfg(seccomp)]
    Guest,
}

impl View<'_> {
    fn roots(self) -> Vec<RealPath> {
        match self {
            Self::Wrapper(shown) => shown.roots.clone(),
            #[cfg(seccomp)]
            Self::Guest => vec![RealPath::universal()],
        }
    }

    fn masks(self) -> Vec<RealPath> {
        match self {
            Self::Wrapper(shown) => shown.scratch(),
            #[cfg(seccomp)]
            Self::Guest => Vec::new(),
        }
    }

    fn may_write(self, fs: &RenderedFs, d: &Dir<Installing>) -> io::Result<bool> {
        let uid = match self {
            Self::Wrapper(_) => {
                if fs.lists().is_some_and(|lists| {
                    !lists
                        .write
                        .iter()
                        .flat_map(Object::names)
                        .any(|w| w.holds_position(d.real()))
                }) {
                    return Ok(false);
                }
                rustix::process::geteuid().as_raw()
            }
            #[cfg(seccomp)]
            Self::Guest => guest_abi::layout::GUEST_ID,
        };
        mutable_by(d.as_fd(), uid)
    }
}

/// Lend the ruleset descriptor in `fds` when the payload must enter one.
/// Directory admissions use the view's roots and respect its masks.
///
/// # Errors
/// As [`plan`]; a ruleset or rule the kernel refuses; an admit that cannot be
/// opened, or that a symlink has replaced since the grant was rendered, or a
/// lend the descriptor limit refuses.
pub(crate) fn build(
    exec: &ExecProjection,
    fs: &RenderedFs,
    view: View<'_>,
    landlock: Landlock,
    fds: &mut FdPlan,
) -> Result<Option<Landlocked>, Error> {
    let Some((handled, scoped)) = plan(exec, landlock)? else {
        return Ok(None);
    };
    #[cfg(seccomp)]
    let scoped = match view {
        View::Wrapper(_) => scoped,
        View::Guest if handled == Rights::NONE => return Ok(None),
        View::Guest => Scoped::NONE,
    };
    let ruleset = Ruleset::create(handled, scoped)
        .map_err(|e| refused(RulesetFailure::Create(OsFailure::from(&e))))?;
    if let Some(table) = kernel_table(exec) {
        admit_exec(&ruleset, table, fs, view).map_err(refused)?;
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

/// Stated writes alone admit sockets. In a guest, skip writes holding any deny:
/// a Landlock directory rule cannot subtract it, and there is no mask.
fn admit_sockets(
    fs: &RenderedFs,
    view: View<'_>,
    sink: &mut Sink<'_>,
) -> Result<(), RulesetFailure> {
    let Some(lists) = fs.lists() else {
        return Ok(());
    };
    let mut dirs = Vec::new();
    for object in &lists.write {
        #[cfg(seccomp)]
        if matches!(view, View::Guest)
            && lists.deny.iter().any(|deny| {
                RealPath::off_the_wire(deny.as_str().as_ref())
                    .map_or(true, |position| object.position.contains_folded(&position))
            })
        {
            continue;
        }
        let path = &object.position;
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
    fs: &RenderedFs,
    view: View<'_>,
) -> Result<(), RulesetFailure> {
    let sink = &mut |_: &RealPath, fd: BorrowedFd<'_>| ruleset.admit(fd, Rights::EXECUTE);
    admit_files(table, sink)?;
    expand(table, view, &vetoes_walk(table, fs, view), sink)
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
    fs: &'a RenderedFs,
    view: View<'a>,
) -> impl Fn(&Dir<Installing>) -> io::Result<bool> + 'a {
    let vetoes =
        !admits_every(table) && table.denies().any(|deny| matches!(deny, ExecDeny::Name(_)));
    move |d| {
        if vetoes {
            view.may_write(fs, d).map(|writable| !writable)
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
            ExecDeny::Name(_) => false,
        })
}

/// Expansion opens no-follow handles relative to held parents.
struct Walk<'w> {
    table: &'w KernelRules,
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
        match (self.walks)(d) {
            Ok(false) => true,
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
