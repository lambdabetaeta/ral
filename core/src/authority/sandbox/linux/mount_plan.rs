//! Bind and mask plan shared by bwrap and [Landlock](super::landlock).

use super::super::reexec::Pinned;
use super::super::warrant::{FdPlan, FdSlot};
use super::super::{RenderedFs, RenderedLists, TOKEN};
use super::host::SandboxFeatures;
use super::{Options, Wrapper};
use crate::authority::policy::FsOp;
use crate::fact::{
    IoKind, IoLeaf, LaunchFailure, ParcelRole, PathIoLeaf, PinFailure, PinnedBinary,
    ProjectionFailure, ProjectionOpenFailure,
};
use crate::path::{
    Dir, Installing, Kind, LexicalPath, Located, Object, RealPath, Rendered, Standing, Trace,
    chmod_by, is_loop, render_real, standing,
};
use crate::site::{Silent, site};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;

/// Apply projection binds before `/proc` and `/dev`. `Spine` binds pin
/// writable directories onto themselves against rename and removal.
/// `Unwritable` binds lay read-only over what may not be written. `Over`
/// overlays the cgroup tree and pinned binaries.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Layer {
    Shown,
    Spine,
    Unwritable,
    Over,
}

/// A bind of an object by handle at one name in the envelope.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Bind {
    pub(super) layer: Layer,
    /// `Write` lets the envelope write through to the host.
    pub(super) op: FsOp,
    pub(super) dest: Rendered,
    /// The object's real name, and its position, held when the binds open.
    pub(super) object: Rendered,
    pub(super) position: RealPath,
}

impl Bind {
    pub(super) fn read_only(
        layer: Layer,
        dest: Rendered,
        (position, object): (RealPath, Rendered),
    ) -> Self {
        Self {
            layer,
            op: FsOp::Read,
            dest,
            object,
            position,
        }
    }

    /// The pinned directory `name` onto itself; `None` where nothing stands
    /// there.  A name that now reaches another object refuses the launch:
    /// bound, it would show that object at `name`.
    fn pin(name: &Rendered) -> Result<Option<Self>, ProjectionFailure> {
        let Some((position, real)) = object(name.as_str())? else {
            return Ok(None);
        };
        if real != *name {
            return Err(ProjectionFailure::PinnedDirectoryRedirected {
                granted: crate::path::shown(name.as_str()),
                reached: crate::path::shown(real.as_str()),
            });
        }
        Ok(Some(Self {
            layer: Layer::Spine,
            op: FsOp::Write,
            dest: real.clone(),
            object: real,
            position,
        }))
    }

    /// Whether `inner`'s name is the host's own symlink beneath `self`: the
    /// mount shows `inner`'s object elsewhere.
    fn spells(&self, inner: &Self) -> bool {
        self.shows(&inner.object).as_ref() != Some(&inner.dest)
    }

    /// Whether `self` already shows `inner`.  A read-only bind laid inside a
    /// writable one would deny writes the grant admits, so only a writable
    /// bind covers a writable object; the host's own symlink within any bind
    /// is covered too, as bwrap will not mount onto one.
    fn covers(&self, inner: &Self) -> bool {
        if self.dest == inner.dest {
            return self.op == FsOp::Write && inner.op == FsOp::Read;
        }
        self.shadows(&inner.dest)
            && (inner.op == FsOp::Read || self.spells(inner) || self.op == FsOp::Write)
    }

    /// Whether this bind's mount hides whatever lay at `name`.
    fn shadows(&self, name: &Rendered) -> bool {
        self.dest.holds_spelled(name.as_str())
    }

    /// Rebase `name` under this bind's destination if the source contains it.
    fn shows(&self, name: &Rendered) -> Option<Rendered> {
        name.rebased(&self.object, &self.dest)
    }
}

/// The binds, each with the slot its handle was lent at, and the denies
/// [`MountPlan`] planned over them.
pub(crate) struct Binds {
    pub(super) lent: Vec<(FdSlot, Bind)>,
    pub(super) denies: Vec<Deny>,
}

impl Binds {
    /// Reuse opened objects; lend each bind a separate descriptor because
    /// bwrap closes it after mounting.
    pub(super) fn open(
        wrapper: &Wrapper<'_>,
        shown: MountPlan,
        fds: &mut FdPlan,
    ) -> Result<Self, LaunchFailure> {
        let MountPlan {
            binds: mut planned,
            tolerated,
            denies,
            ..
        } = shown;
        if let Some(tree) = cgroup_tree(&wrapper.host)
            && let (Some(object), Some((_, dest))) = (
                object(&tree).map_err(LaunchFailure::Projection)?,
                object(CGROUP).map_err(LaunchFailure::Projection)?,
            )
        {
            planned.push(Bind::read_only(Layer::Over, dest, object));
        }
        let mut opened = BTreeMap::new();
        for bind in &planned {
            if !opened.contains_key(&bind.position) {
                let held = open_object(&bind.position, tolerated.contains(&bind.position))
                    .map_err(LaunchFailure::Projection)?;
                opened.insert(bind.position.clone(), held);
            }
        }
        let mut lent = Vec::new();
        for bind in planned {
            if let Some(Some(held)) = opened.get(&bind.position) {
                let source = leaf_fd(held).map_err(|e| {
                    LaunchFailure::Projection(ProjectionFailure::CopyHandle {
                        path: bind.object.as_str().to_owned(),
                        cause: Box::new(crate::io::failure(&e)),
                    })
                })?;
                lent.push((
                    fds.lend(source, ParcelRole::Bind(bind.dest.as_str().to_owned()))
                        .map_err(LaunchFailure::Parcel)?,
                    bind,
                ));
            }
        }
        let bwraps = std::iter::once(wrapper.bwrap).chain(super::bwraps().map(|(pin, _)| pin));
        let pins = (bwraps.map(|pin| (PinnedBinary::Bwrap, pin)))
            .chain([(PinnedBinary::Ral, wrapper.trampoline)]);
        let mut binds = Self { lent, denies };
        for (bind, pin) in pinned(&binds, pins)? {
            binds.lent.push((
                fds.lend(pin, ParcelRole::Bind(bind.dest.as_str().to_owned()))
                    .map_err(LaunchFailure::Parcel)?,
                bind,
            ));
        }
        Ok(binds)
    }

    pub(super) fn layer(&self, layer: Layer) -> impl Iterator<Item = &(FdSlot, Bind)> {
        self.lent
            .iter()
            .filter(move |(_, bind)| bind.layer == layer)
    }

    /// Names still visible after the overlaid binds replace their destinations.
    pub(super) fn names(&self, name: &Rendered) -> Vec<Rendered> {
        let mut names: Vec<_> = (self.layer(Layer::Shown))
            .filter_map(|(_, bind)| bind.shows(name))
            .chain([name.clone()])
            .filter(|name| !self.layer(Layer::Over).any(|(_, bind)| bind.shadows(name)))
            .chain(
                self.layer(Layer::Over)
                    .filter_map(|(_, bind)| bind.shows(name)),
            )
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub(super) fn render(&self, c: &mut Options, layer: Layer) {
        for (slot, bind) in self.layer(layer) {
            let op = match bind.op {
                FsOp::Read => "--ro-bind-fd",
                FsOp::Write => "--bind-fd",
            };
            c.args([op, &slot.fd().to_string(), bind.dest.as_str()]);
        }
    }
}

/// Mount plan before source handles are opened.
pub(crate) struct MountPlan {
    pub(super) binds: Vec<Bind>,
    /// The baseline's objects, which a host may keep from this user.
    pub(super) tolerated: BTreeSet<RealPath>,
    /// The deduped objects the view is rooted at: every shown object under a
    /// restricted fs, `/` under an unrestricted one.
    pub(super) roots: Vec<RealPath>,
    /// Masks sorted by name.
    pub(super) denies: Vec<Deny>,
}

impl MountPlan {
    /// Show read scopes and write prefixes at real and granted names, skipping
    /// covered binds. Bind read-only before writable and parents before children.
    /// Self-binds pin existing directories without adding roots. Read deny shapes
    /// for the mask plan.
    pub(crate) fn of(fs: &RenderedFs) -> Result<Self, ProjectionFailure> {
        let RenderedFs::Restricted(lists) = fs else {
            return Ok(Self {
                binds: Vec::new(),
                tolerated: BTreeSet::new(),
                roots: vec![RealPath::universal()],
                denies: Vec::new(),
            });
        };
        let mut names: Vec<_> = binds(&lists.read, FsOp::Read)
            .chain(binds(&lists.write, FsOp::Write))
            .collect();
        names.sort();
        names.dedup();
        let binds: Vec<_> = (names.iter())
            .filter(|inner| !names.iter().any(|outer| outer.covers(inner)))
            .cloned()
            .collect();
        let roots = (binds.iter().map(|bind| &bind.position))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let (mut denies, mut unwritable) = (Vec::new(), BTreeSet::new());
        for (from, name) in &lists.deny {
            let stood = denied_at(name, lists)?;
            match from {
                FsOp::Read => denies.push(Deny {
                    name: name.clone(),
                    mask: DenyMask::of(stood.as_ref().and_then(Trace::kind)),
                    position: stood.map(|at| at.real().clone()),
                }),
                FsOp::Write => unwritable.extend(read_only_over(name, stood, &binds)),
            }
        }
        // Pin parents before children. An enclosing writable bind already
        // covers the contents of each pin.
        let mut spine = Vec::new();
        for name in &lists.pinned_dirs {
            if denied_at(name, lists)?.is_some() {
                spine.extend(Bind::pin(name)?);
            }
        }
        Ok(Self {
            binds: (binds.into_iter().chain(spine)).chain(unwritable).collect(),
            tolerated: lists.tolerated.clone(),
            roots,
            denies,
        })
    }

    /// The positions masked by a scratch tmpfs, which the payload may `chmod`
    /// open: each deny that stood as a directory.
    pub(super) fn scratch(&self) -> Vec<RealPath> {
        (self.denies.iter())
            .filter(|deny| deny.mask == DenyMask::EmptyDir)
            .filter_map(|deny| deny.position.clone())
            .collect()
    }
}

/// A read-only bind of what `stood` at `name`, wherever `shown` makes it
/// writable.  An absent name is left absent and a link skipped, as for a mask.
fn read_only_over(name: &Rendered, stood: Option<Trace>, shown: &[Bind]) -> Vec<Bind> {
    let Some(stood) = stood.filter(|at| at.kind() != Some(Kind::Symlink)) else {
        return Vec::new();
    };
    (shown.iter())
        .filter(|bind| bind.op == FsOp::Write)
        .filter_map(|bind| bind.shows(name))
        .map(|dest| {
            let object = (stood.real().clone(), name.clone());
            Bind::read_only(Layer::Unwritable, dest, object)
        })
        .collect()
}

/// A deny as planned: the mask its name takes, and where the name led.
pub(super) struct Deny {
    pub(super) name: Rendered,
    pub(super) mask: DenyMask,
    /// `None` where nothing stands there.
    pub(super) position: Option<RealPath>,
}

/// `objects`, each by its real name and by every name it is shown at.
fn binds(objects: &[Object], op: FsOp) -> impl Iterator<Item = Bind> {
    objects.iter().flat_map(move |object| {
        (object.names()).map(move |dest| Bind {
            layer: Layer::Shown,
            op,
            dest: dest.clone(),
            object: object.real.clone(),
            position: object.position.clone(),
        })
    })
}

/// Return a resolved object's position and real name, if present.
pub(super) fn object(
    name: &(impl AsRef<Path> + ?Sized),
) -> Result<Option<(RealPath, Rendered)>, ProjectionFailure> {
    let name = name.as_ref();
    let Some(spelling) = LexicalPath::absolute(name) else {
        return Ok(None);
    };
    match RealPath::of(&spelling) {
        Ok(real) => {
            let rendered = render_real(&real)?.into_iter().next();
            Ok(rendered.map(|name| (real, name)))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unresolved(name, &e)),
    }
}

pub(super) fn unresolved(name: &Path, e: &io::Error) -> ProjectionFailure {
    ProjectionFailure::Resolve {
        path: crate::path::shown(name),
        cause: Box::new(crate::io::failure(e)),
    }
}

/// The object at `position`, held in the host to be mounted; `None` where
/// nothing is there, or it is `optional` and kept from this user.
pub(super) fn open_object(
    position: &RealPath,
    optional: bool,
) -> Result<Option<Located<Installing>>, ProjectionFailure> {
    match open_nofollow(position) {
        Err(ProjectionOpenFailure::Failed { cause, .. })
            if optional
                && matches!(
                    cause.leaf.as_ref(),
                    IoLeaf::Os(os) if os.kind == IoKind::PermissionDenied
                ) =>
        {
            Ok(None)
        }
        opened => opened.map_err(ProjectionFailure::Open),
    }
}

/// `real`, held in the host never through a symlink, so a mount or a
/// Landlock rule attaches to the inode the grant rendered; `None` where it
/// names nothing.
pub(super) fn open_nofollow(
    real: &RealPath,
) -> Result<Option<Located<Installing>>, ProjectionOpenFailure> {
    real.open_nofollow(&TOKEN)
        .map_err(|source| open_failure(real, &source))
}

/// The descriptor `held` lends, which every position held on Linux has.
pub(super) fn leaf_fd(held: &Located<Installing>) -> io::Result<std::os::fd::BorrowedFd<'_>> {
    held.leaf_fd().ok_or_else(|| {
        io::Error::other(crate::fact::IoCause::new(crate::fact::IoLeaf::Path(
            PathIoLeaf::NotHeld,
        )))
    })
}

/// [`open_nofollow`] where `real` must be a directory: `None` also where it
/// is not one.
pub(super) fn open_dir_nofollow(
    real: &RealPath,
) -> Result<Option<Dir<Installing>>, ProjectionOpenFailure> {
    real.open_dir_nofollow(&TOKEN)
        .map_err(|source| open_failure(real, &source))
}

pub(super) fn open_failure(real: &RealPath, source: &io::Error) -> ProjectionOpenFailure {
    let path = crate::path::shown(real.as_path());
    if is_loop(source) {
        ProjectionOpenFailure::Linked(path)
    } else {
        ProjectionOpenFailure::Failed {
            path,
            cause: Box::new(crate::io::failure(source)),
        }
    }
}

/// Overlay the executable pins read-only at every name `binds` shows them,
/// to prevent writes and renames. Unlinked pins still exec by descriptor.
fn pinned<'a>(
    binds: &Binds,
    pins: impl Iterator<Item = (PinnedBinary, &'a Pinned)>,
) -> Result<Vec<(Bind, BorrowedFd<'a>)>, LaunchFailure> {
    let mut locked: Vec<(Bind, BorrowedFd<'a>)> = Vec::new();
    for (role, pin) in pins {
        let what = crate::path::shown(pin.arg0());
        let names = pin.names().map_err(|e| {
            LaunchFailure::Pin(PinFailure::CurrentNameRead {
                role,
                path: what,
                cause: Box::new(crate::io::failure(&e)),
            })
        })?;
        let Some(name) = names else { continue };
        let Some((position, real)) = object(&name).map_err(LaunchFailure::Projection)? else {
            continue;
        };
        for dest in binds.names(&real) {
            if locked.iter().all(|(bind, _)| bind.dest != dest) {
                let at = (position.clone(), real.clone());
                locked.push((Bind::read_only(Layer::Over, dest, at), pin.fd()));
            }
        }
    }
    Ok(locked)
}

/// The envelope's cgroup tree, a read-only bind over every other mount.
pub(super) const CGROUP: &str = "/sys/fs/cgroup";

/// Match `/sys/fs/cgroup` to `/proc/self/cgroup`: bind the namespace root
/// for a private cgroup namespace and the host tree otherwise. Overlay any
/// projection binds of `/sys`.
fn cgroup_tree(host: &SandboxFeatures) -> Option<String> {
    if host.private_cgroup {
        own_cgroup().map(|own| format!("{CGROUP}{own}"))
    } else {
        Some(CGROUP.to_string())
    }
}

/// Read the absolute cgroup path without a trailing slash from a single
/// cgroup2 `0::` line. Return `None` on v1 and hybrid hosts.
pub(super) fn own_cgroup() -> Option<String> {
    let table = site!(
        Silent::OwnCgroup,
        std::fs::read_to_string("/proc/self/cgroup")
    )
    .ok()?;
    let mut lines = table.lines();
    let own = lines.next()?.strip_prefix("0::")?;
    lines
        .next()
        .is_none()
        .then(|| own.trim_end_matches('/').to_string())
}

/// Mask existing denied objects at each visible name. Match the object's
/// kind; bwrap rejects a directory mask over a file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DenyMask {
    /// A mode-zero tmpfs. Its owner can `chmod` it into writable scratch;
    /// the denied host directory stays hidden. A fixed mode would require a
    /// read-only source bind.
    EmptyDir,
    /// A device node bound without `MS_DEV`: unopenable, `EACCES` either way.
    UnopenableNode,
    /// Skip the symlink itself; mask its resolved target.
    OnItsTarget,
    /// Leave the name absent. Creating a mountpoint would fail on a read-only
    /// bind or modify the host through a writable bind. The kernel mask does
    /// not prevent creation under the writable bind; the in-process guard
    /// still checks the exclusion.
    LeftAbsent,
}

impl DenyMask {
    /// The mask an object of `kind` needs; a name that stands nothing, none.
    pub(super) fn of(kind: Option<Kind>) -> Self {
        match kind {
            Some(Kind::Symlink) => Self::OnItsTarget,
            Some(Kind::File | Kind::Other) => Self::UnopenableNode,
            Some(Kind::Dir) => Self::EmptyDir,
            None => Self::LeftAbsent,
        }
    }

    pub(super) fn render(self, c: &mut Options, at: &str) {
        match self {
            Self::EmptyDir => {
                c.args(["--perms", "0000", "--tmpfs", at]);
            }
            Self::UnopenableNode => {
                c.args(["--ro-bind", "/dev/null", at]);
            }
            Self::OnItsTarget | Self::LeftAbsent => {}
        }
    }
}

/// What stands at the denied `name`, or on the way to one; `None` where nothing
/// does. A closed folder hides it from every program too, unless one may open that
/// folder: its owner, where it writes and no mask lies over it.
fn denied_at(name: &Rendered, lists: &RenderedLists) -> Result<Option<Trace>, ProjectionFailure> {
    let spelled = LexicalPath::absolute_str(name.as_str()).expect("a rendered name is absolute");
    let closed = match standing(&spelled).map_err(|e| unresolved(spelled.as_path(), &e))? {
        Standing::Object(at) => return Ok(Some(at)),
        Standing::Absent => return Ok(None),
        Standing::Closed(folder) => folder,
    };
    let mut written = lists.write.iter().flat_map(Object::names);
    if !written.any(|at| at.holds_position(&closed))
        || (lists.denied(FsOp::Read)).any(|at| at.holds_position(&closed))
    {
        return Ok(None);
    }
    if let Some(folder) = open_dir_nofollow(&closed).map_err(ProjectionFailure::Open)?
        && !chmod_by(folder.as_fd(), rustix::process::geteuid().as_raw())
            .map_err(|e| unresolved(closed.as_path(), &e))?
    {
        return Ok(None);
    }
    Err(ProjectionFailure::ClosedFolder {
        folder: crate::path::shown(closed.as_path()),
        exclusion: name.as_str().to_owned(),
    })
}
