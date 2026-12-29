//! At spawn, fold the same filesystem and exec tables the guard judges.
//! Launch support joins as allowances subject to all exclusions.

#[cfg(seccomp)]
use crate::authority::policy::Meet;
use crate::authority::policy::{
    Admitted, Baseline, FsAllow, FsLayer, FsOp, FsRules, GrantPath, GrantStack, Join, KernelRules,
    region, rules,
};
#[cfg(target_os = "linux")]
use crate::authority::policy::{ExecDeny, Extent, KernelAllow};
#[cfg(unix)]
use crate::authority::policy::{Subject, Withheld};
#[cfg(unix)]
use crate::fact::ProjectionFailure;
use crate::path::{Excluded, RealPath};
#[cfg(unix)]
use crate::path::{Object, Rendered, pinned_dirs, render_excluded, render_objects};
use std::collections::BTreeSet;

/// The fs half of a projection: the lists a backend renders.
///
/// Allowances and exclusions stay as the guard judges them, up to rendering:
/// an exclusion with the objects its walk held and the least op it takes away.
/// `A` names an allowance and `X` an exclusion: [`FsAllow`] and `GrantPath<Excluded>` as folded, `Object` and
/// `Rendered` as rendered.  `P` holds the pins: `()` until rendered, so a
/// folded projection cannot carry any.  `W` is `Written` once rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsLists<A = FsAllow, X = GrantPath<Excluded>, P = (), W = Vec<A>> {
    /// The live read region: authored reads and writes, the run places, the
    /// live support and the [`Baseline`].
    pub(crate) read: Vec<A>,
    /// The live write prefixes.  Only prefixes: a place is never written.
    pub(crate) write: W,
    pub(crate) deny: Vec<(FsOp, X)>,
    /// Whether no outside socket is opened, even where a write would open it
    /// ([`GrantStack::shuts_sockets`]).
    pub(crate) sockets_shut: bool,
    /// Unix pins rendered exclusion ancestors within rendered write prefixes,
    /// including both spelled and resolved chains, against rename and removal.
    pub(crate) pinned_dirs: P,
    /// The positions among `read` the [`Baseline`] supplies, which a host may
    /// keep from this user: Linux, opening what it shows, drops one it cannot.
    #[cfg(target_os = "linux")]
    pub(crate) tolerated: BTreeSet<RealPath>,
}

/// Empty under any naming: rules over no paths, the shape a backend falls back
/// to at the unrestricted top.  Hand-written because the derive would demand
/// `A: Default`.
impl<A, X, P: Default, W: Default> Default for FsLists<A, X, P, W> {
    fn default() -> Self {
        Self {
            read: Vec::new(),
            write: W::default(),
            deny: Vec::new(),
            sockets_shut: false,
            pinned_dirs: P::default(),
            #[cfg(target_os = "linux")]
            tolerated: BTreeSet::new(),
        }
    }
}

impl<A, X, P, W> FsLists<A, X, P, W> {
    /// The exclusions that take `op` away.
    #[cfg(any(unix, test))]
    pub(crate) fn denied(&self, op: FsOp) -> impl Iterator<Item = &X> {
        (self.deny.iter())
            .filter(move |&&(from, _)| from <= op)
            .map(|(_, deny)| deny)
    }
}

#[cfg(target_os = "linux")]
impl FsLists {
    /// The table for `op` as Landlock walks one.
    pub(super) fn kernel(&self, op: FsOp) -> KernelRules {
        let allows = match op {
            FsOp::Read => &self.read,
            FsOp::Write => &self.write,
        };
        KernelRules::new(
            allows.iter().map(|allow| {
                KernelAllow::Dir(match allow {
                    FsAllow::Any => Extent::default(),
                    FsAllow::Prefix(prefix) => prefix.real.clone(),
                    FsAllow::RunPlace(position) => Extent {
                        position: Some(position.clone()),
                        passed: Vec::new(),
                    },
                })
            }),
            self.denied(op).cloned().map(ExecDeny::Dir),
        )
    }
}

#[cfg(unix)]
impl FsLists {
    /// The read table's verdict on `s`: what the kernel reads, live
    /// support and the floor among it.  Dropping a dead allowance changes no
    /// verdict, since one supports only what an exclusion already holds.
    pub(crate) fn read_withheld(
        &self,
        s: crate::path::Subject<'_>,
    ) -> Option<Withheld<GrantPath<Excluded>>> {
        let denies = self.denied(FsOp::Read).cloned();
        FsRules::new(self.read.iter().cloned(), denies).withheld(s)
    }

    /// Snapshot the recorded and current positions of excluded names and
    /// targets, each with the least op taken away there.
    pub(crate) fn exclusion_positions(&self) -> Vec<(FsOp, RealPath)> {
        (self.deny.iter())
            .flat_map(|(from, deny)| deny.real.positions().into_iter().map(|at| (*from, at)))
            .collect()
    }
}

/// OS-renderable view of the meet-folded fs policy.
///
/// `Unrestricted` is the lattice top: the stack writes the root and excludes
/// nothing, so the profile passes fs through with broad `file-read*`/
/// `file-write*` on macOS, `--dev-bind / /` on Linux. An empty `Restricted` is
/// the other extreme: fs was attenuated to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "test-util"), derive(Default))]
pub enum FsProjection<A = FsAllow, X = GrantPath<Excluded>, P = (), W = Vec<A>> {
    #[cfg_attr(any(test, feature = "test-util"), default)]
    Unrestricted,
    Restricted(FsLists<A, X, P, W>),
}

impl<A, X, P, W> FsProjection<A, X, P, W> {
    /// The lists when restricted, `None` at the unrestricted top.
    pub(crate) fn lists(&self) -> Option<&FsLists<A, X, P, W>> {
        match self {
            Self::Unrestricted => None,
            Self::Restricted(r) => Some(r),
        }
    }
}

/// The filesystem projection with every name rendered and its pins derived.
#[cfg(unix)]
pub(crate) type RenderedFs = FsProjection<Object, Rendered, Vec<Rendered>, Written>;
#[cfg(unix)]
pub(crate) type RenderedLists = FsLists<Object, Rendered, Vec<Rendered>, Written>;

/// The rendered places given for writing, before what is denied within them.
/// Whether programs may write somewhere, `RenderedLists::writes` alone says.
#[cfg(unix)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Written(Vec<Object>);

#[cfg(unix)]
impl Written {
    /// For a backend that lays each out, and the denials over them.
    pub(super) fn laid(&self) -> &[Object] {
        &self.0
    }
}

#[cfg(target_os = "linux")]
impl RenderedLists {
    /// Whether programs may write at `at`: a written place holds it, and no denial does.
    pub(super) fn writes(&self, at: &RealPath) -> bool {
        (self.write.0.iter().flat_map(Object::names)).any(|w| w.holds_position(at))
            && !self.denied(FsOp::Write).any(|d| d.holds_position(at))
    }
}

#[cfg(unix)]
impl FsProjection {
    /// Render resolved positions and derive pins from the rendered exclusion
    /// and write paths.
    ///
    /// # Errors
    ///
    /// A name whose expansion cannot be spelled faithfully, as
    /// [`render_excluded`] refuses it.
    pub(crate) fn rendered(&self) -> Result<RenderedFs, ProjectionFailure> {
        let Self::Restricted(lists) = self else {
            return Ok(RenderedFs::Unrestricted);
        };
        let positions = lists.exclusion_positions();
        let every = || positions.iter().map(|(_, at)| at);
        let outright = positions.iter().filter(|(from, _)| *from == FsOp::Read);
        let outright = render_excluded(outright.map(|(_, at)| at))?;
        let deny = (render_excluded(every())?.into_iter())
            .map(|name| {
                let from = if outright.contains(&name) {
                    FsOp::Read
                } else {
                    FsOp::Write
                };
                (from, name)
            })
            .collect();
        let prefixes: Vec<_> = lists
            .write
            .iter()
            .map(|scope| {
                scope
                    .real()
                    .map_or_else(RealPath::universal, RealPath::clone)
            })
            .collect();
        Ok(RenderedFs::Restricted(FsLists {
            read: objects(&lists.read)?,
            pinned_dirs: pinned_dirs(every(), &prefixes)?,
            write: Written(objects(&lists.write)?),
            deny,
            sockets_shut: lists.sockets_shut,
            #[cfg(target_os = "linux")]
            tolerated: lists.tolerated.clone(),
        }))
    }
}

/// Exec rules for the kernel: the stack's table as the kernel holds it, its
/// support joined as allows ([`for_kernel`](crate::authority::policy::ExecRules::for_kernel),
/// [`KernelRules::with_support`]).
///
/// `Unrestricted` where exec denotes `t`: the in-process guard alone checks,
/// and its exclusions are the table's own.  `Restricted` closes the OS layer
/// around the same table, shutting the `sh -c "PATH=…; cmd"` route by which a
/// sandboxed child re-execs binaries the guard never sees.  An empty
/// `Restricted` admits nothing.  Its paths are [`RealPath`]s, frozen at grant,
/// and stay so until the backend that needs other spellings renders them with
/// `path::render_real`, which never re-resolves one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "test-util"), derive(Default))]
pub(crate) enum ExecProjection {
    #[cfg_attr(any(test, feature = "test-util"), default)]
    Unrestricted,
    Restricted(KernelRules),
}

#[cfg(seccomp)]
impl ExecProjection {
    /// Law 7 in one table: execution meets reading where no mount holds reads.
    pub(super) fn meet_read(&self, fs: &FsProjection) -> Self {
        let Some(lists) = fs.lists() else {
            return self.clone();
        };
        let read = lists.kernel(FsOp::Read);
        Self::Restricted(match self {
            Self::Unrestricted => read,
            Self::Restricted(table) => {
                let table = if super::linux::landlock::admits_every(table) {
                    // Narrowing by reads must not activate advisory vetoes.
                    KernelRules::new(
                        table.allows().cloned(),
                        table
                            .denies()
                            .filter(|deny| !matches!(deny, ExecDeny::Name(_)))
                            .cloned(),
                    )
                } else {
                    table.clone()
                };
                table.meet(read)
            }
        })
    }
}

/// The OS-renderable projection of the effective grant, produced by
/// [`SandboxProjection::of`] after meet-folding the whole stack.
///
/// The platform backends `authority::sandbox::{linux, macos, windows}` render it,
/// in the launching process. Unlike a [`Layer`](crate::authority::policy::Layer),
/// no further composition can widen it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "test-util"), derive(Default))]
pub struct SandboxProjection {
    pub fs: FsProjection,
    pub offline: bool,
    /// False too where this host cannot withhold the GPU.
    pub gpu_withheld: bool,
    pub(crate) exec: ExecProjection,
    /// Where Landlock looks for no denied name but in the table's other
    /// directories.
    #[cfg(target_os = "linux")]
    pub(crate) unsearched: Vec<RealPath>,
}

impl SandboxProjection {
    /// Whether `grants` confine what they admit, whatever that is: iff
    /// [`Self::of`] projects.
    pub(crate) fn confines(grants: &GrantStack) -> bool {
        use crate::authority::sandbox::{EXEC_ENFORCED, WITHHOLDS_GPU};
        !grants.fs_is_top()
            || grants.offline()
            || (WITHHOLDS_GPU && grants.gpu_withheld())
            || (EXEC_ENFORCED && !grants.exec_is_top())
    }

    /// Meet-fold the stack's fs, net, gpu, and exec dimensions into the
    /// OS-renderable projection; the GPU only where this host withholds it
    /// ([`crate::authority::sandbox::WITHHOLDS_GPU`]).  Exec is the stack's
    /// table, compiled here once, as the kernel holds it.  An axis that denotes
    /// `t` projects as unrestricted, though an `every` table's run places still
    /// reach the read region.  `None` when no axis restricts, nor exec where the
    /// host's backend renders it ([`crate::authority::sandbox::EXEC_ENFORCED`]),
    /// so the caller can skip OS sandbox setup entirely.
    ///
    /// Support (carriers of `admitted`'s file, and the Linux linker where exec
    /// is restricted) is computed once for every launch with a restricted fs or
    /// exec, filtered to the live files no exec or fs exclusion covers, and
    /// joined into the read region as places and into the exec table as file
    /// allows.  A caller launching nothing passes `None`.
    #[cfg_attr(
        windows,
        allow(
            unused_variables,
            reason = "support is carried only where exec is enforced"
        )
    )]
    pub(crate) fn of(
        grants: &GrantStack,
        baseline: &Baseline,
        admitted: Option<&Admitted>,
    ) -> Option<Self> {
        if !Self::confines(grants) {
            return None;
        }
        let regions = (!grants.fs_is_top())
            .then(|| [FsOp::Read, FsOp::Write].map(|op| region(grants, op, baseline)));

        // Attenuated exec is worth an OS sandbox exactly where a backend
        // carries the rules into the kernel, which is the backends' fact to
        // state and `authority::sandbox::EXEC_ENFORCED`'s to answer.  The in-process guard
        // runs on every platform regardless; the kernel layer is what sees the
        // re-execs it cannot (`sh -c`).
        let kernel = (!grants.exec_is_top() && crate::authority::sandbox::EXEC_ENFORCED)
            .then(|| rules(grants).for_kernel());

        #[cfg(unix)]
        let live = live_support(
            kernel.as_ref(),
            regions.as_ref().map(|[read, _]| read),
            admitted,
        );
        // No kernel exec layer to carry support for.
        #[cfg(windows)]
        let live = BTreeSet::<RealPath>::new();
        let exec = kernel.map_or(ExecProjection::Unrestricted, |kernel| {
            ExecProjection::Restricted(kernel.with_support(&live))
        });
        let fs = match regions {
            Some([read, write]) => {
                let read = read.join(FsRules::new(
                    live.iter().map(|s| FsAllow::RunPlace(s.clone())),
                    [],
                ));
                FsProjection::Restricted(FsLists {
                    read: read.live().cloned().collect(),
                    write: write.live().cloned().collect(),
                    // Every layer's, as said: one denied both ways is listed twice.
                    deny: (grants.fs().flat_map(FsLayer::denies))
                        .map(|(from, deny)| (from, deny.clone()))
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    sockets_shut: grants.shuts_sockets(),
                    pinned_dirs: (),
                    #[cfg(target_os = "linux")]
                    tolerated: (read.live().filter_map(FsAllow::real))
                        .filter(|&position| baseline.allows().any(|b| b.real() == Some(position)))
                        .cloned()
                        .collect(),
                })
            }
            None => FsProjection::Unrestricted,
        };
        Some(Self {
            fs,
            offline: grants.offline(),
            gpu_withheld: crate::authority::sandbox::WITHHOLDS_GPU && grants.gpu_withheld(),
            exec,
            #[cfg(target_os = "linux")]
            unsearched: crate::authority::policy::unsearched(grants),
        })
    }
}

/// `scopes` as their objects, each frozen allowance by its real path.
#[cfg(unix)]
fn objects(scopes: &[FsAllow]) -> Result<Vec<Object>, ProjectionFailure> {
    let universal = RealPath::universal();
    let none: &[RealPath] = &[];
    let named = scopes.iter().map(|scope| match scope {
        FsAllow::Any => (&universal, None, none),
        FsAllow::Prefix(GrantPath { written, real }) => {
            let position = real.real().unwrap_or(&universal);
            (position, Some(written), real.passed.as_slice())
        }
        FsAllow::RunPlace(place) => (place, None, none),
    });
    render_objects(named)
}

/// The live support `S'`: the carriers of the launched file and, where exec is
/// restricted, of every live file, with the Linux linkers, less every file an
/// exec exclusion (`kernel`) or an fs exclusion (`read`) covers.  Support
/// yields to every exclusion on either axis: a file that cannot be both run and
/// read serves no launch.
#[cfg(unix)]
fn live_support(
    kernel: Option<&KernelRules>,
    read: Option<&FsRules>,
    admitted: Option<&Admitted>,
) -> BTreeSet<RealPath> {
    use crate::authority::policy::Program;
    let launched = admitted.and_then(|a| match a.program() {
        Program::File { located, .. } => Some(located.real()),
        Program::Tool(_) => None,
    });
    let files = kernel.into_iter().flat_map(KernelRules::allowed_files);
    let excluded = |trace: &crate::path::Trace| {
        let at = crate::path::Subject::Access(trace);
        kernel.is_some_and(|k| k.excludes(Subject::Program(at)))
            || read.is_some_and(|r| r.excludes(at))
    };
    let mut support = super::carriers(launched.into_iter().chain(files), excluded);
    if kernel.is_some() {
        support.extend(super::carriers::linkers(excluded));
    }
    support
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod rendered_tests {
    use super::*;
    use crate::path::{GrantSpelling, Trace, utf8};

    fn excluding(path: &str) -> GrantPath<Excluded> {
        GrantPath::<Excluded>::walk(GrantSpelling::new(path)).expect("an exclusion walks")
    }

    #[cfg(seccomp)]
    #[test]
    fn meet_read_is_law_seven() {
        use crate::authority::policy::Veto;
        use crate::test_helper::{Tree, trace};

        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(
            tmp.path(),
            [
                "/bin/ok",
                "/bin/denied",
                "/bin/vetoed",
                "/support/ok",
                "/out",
            ],
        );
        let bin = GrantPath::<Trace>::walk(GrantSpelling::new(&tree.at("/bin"))).unwrap();
        let deny = excluding(&tree.at("/bin/denied"));
        let support = trace(tree.path("/support")).real().clone();
        let fs = FsProjection::Restricted(FsLists {
            read: vec![FsAllow::Prefix(bin.clone()), FsAllow::RunPlace(support)],
            deny: vec![(FsOp::Read, deny.clone())],
            ..FsLists::default()
        });
        let deny = ExecDeny::Dir(deny);
        let dir = KernelAllow::Dir(bin.real);
        let veto = ExecDeny::Name(Veto::of("vetoed"));
        let permits = |table: &KernelRules, path: &str| {
            let at = trace(tree.path(path));
            table
                .evidence(Subject::Program(crate::path::Subject::Access(&at)))
                .permits()
        };
        let scenarios = [
            (
                ExecProjection::Restricted(KernelRules::new([dir], [veto.clone()])),
                false,
                false,
            ),
            (ExecProjection::Unrestricted, true, true),
            (
                ExecProjection::Restricted(KernelRules::new([KernelAllow::Any], [veto.clone()])),
                true,
                true,
            ),
            (
                ExecProjection::Restricted(KernelRules::new(
                    [KernelAllow::Dir(Extent::default())],
                    [veto.clone()],
                )),
                true,
                true,
            ),
        ];
        for (exec, reads_support, runs_vetoed) in scenarios {
            assert_eq!(exec.meet_read(&FsProjection::Unrestricted), exec);
            let ExecProjection::Restricted(table) = exec.meet_read(&fs) else {
                panic!("the read region restricts execution");
            };
            assert!(permits(&table, "/bin/ok"));
            assert!(!permits(&table, "/bin/denied"));
            assert!(!permits(&table, "/out"));
            assert_eq!(permits(&table, "/support/ok"), reads_support);
            assert_eq!(permits(&table, "/bin/vetoed"), runs_vetoed);
            assert!(table.denies().any(|d| *d == deny));
            assert_eq!(table.denies().any(|d| *d == veto), !runs_vetoed);
        }
    }

    /// Every ancestor of a deny within a write prefix is pinned, the prefix's
    /// root included.  Containment: the renderer may add spellings.
    #[test]
    fn a_denys_ancestors_within_a_write_prefix_are_pinned() {
        for (write, deny, pins) in [
            (
                Some("/repo"),
                "/repo/a/b/secret",
                &["/repo", "/repo/a", "/repo/a/b"][..],
            ),
            (Some("/repo"), "/etc/secret", &[]),
            (None, "/repo/.ssh/id_rsa", &[]),
        ] {
            let write = write.map(|path| {
                let written = GrantSpelling::new(path);
                FsAllow::Prefix(GrantPath::<Trace>::walk(written).unwrap())
            });
            let fs = FsProjection::Restricted(FsLists {
                write: write.into_iter().collect(),
                deny: vec![(FsOp::Read, excluding(deny))],
                ..FsLists::default()
            });
            let rendered = fs.rendered().unwrap();
            let pinned: Vec<_> = (rendered.lists().unwrap().pinned_dirs.iter())
                .map(crate::path::Rendered::as_str)
                .collect();
            assert_eq!(pinned.is_empty(), pins.is_empty(), "{deny}: {pinned:?}");
            assert!(
                pins.iter().all(|pin| pinned.contains(pin)),
                "{deny}: {pinned:?}"
            );
        }
    }

    /// On macOS an allowance renders as its frozen real path, not the grant
    /// spelling that went through a symlink.
    #[test]
    fn an_allowance_renders_as_its_frozen_real_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::test_helper::real(tmp.path());
        let real = root.as_path().join("real");
        let link = root.as_path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let linked = FsAllow::Prefix(
            GrantPath::<Trace>::walk(GrantSpelling::new(utf8(&link).unwrap()))
                .expect("a link walks"),
        );
        let fs = FsProjection::Restricted(FsLists {
            read: vec![linked],
            ..FsLists::default()
        });
        let out = fs.rendered().expect("ASCII paths render");
        let lists = out.lists().expect("restricted");
        let object = &lists.read[0];
        assert_eq!(object.real.as_str(), utf8(&real).unwrap());
        #[cfg(target_os = "macos")]
        assert!(object.names().all(|n| !n.as_str().contains("link")));
        #[cfg(target_os = "linux")]
        assert_eq!(object.spellings.len(), 1);
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::ExecProjection;
    use crate::authority::grant::value::{AnyWord, Grant, Item, Side, Target, listed};
    use crate::authority::policy::Baseline;
    #[cfg(target_os = "linux")]
    use crate::path::GrantSpelling;
    use crate::path::utf8;
    use crate::test_access::fs_read_paths;
    use crate::test_helper::{absolute, layer, stack};

    fn authored(read: Option<&str>, run: Option<&str>) -> Grant {
        Grant {
            allow: Side {
                read: read.and_then(|w| listed([absolute(w)])),
                run: run.and_then(|dir| listed([Target::Dir(absolute(dir))])),
                ..Side::default()
            },
            ..Grant::default()
        }
    }

    fn project(base: Grant) -> super::SandboxProjection {
        project_layer(layer(base))
    }

    fn project_layer(base: crate::authority::policy::Layer) -> super::SandboxProjection {
        crate::test_helper::core_shell()
            .with_layer(base, |sh| sh.sandbox_projection().expect("restricted"))
    }

    #[cfg(target_os = "linux")]
    fn running(allow: &[Target]) -> crate::authority::policy::Layer {
        layer(Grant {
            allow: Side {
                run: listed(allow.to_vec()),
                ..Side::default()
            },
            ..Grant::default()
        })
    }

    /// `system` alone leaves its libraries unsearched; a folder that holds one,
    /// however it is written and wherever in the stack, has it searched.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_library_is_unsearched_only_where_no_grant_names_it() {
        use crate::authority::grant::freeze::Selector;
        use crate::authority::grant::toolchains::Toolchain;
        use crate::authority::policy::unsearched;
        use crate::test_helper::real;
        let lib = real("/usr/lib");
        let unread = |layers: Vec<_>| unsearched(&stack(layers)).contains(&lib);
        let dir = |at: &str| Target::Dir(absolute(at));
        let system = Target::Select(Selector::Toolchain(Toolchain::System));
        let alone = running(std::slice::from_ref(&system));
        assert!(unread(vec![alone.clone()]));
        assert!(unread(vec![running(&[system.clone(), dir("/usr/lib/x")])]));
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink("/usr/lib", &link).unwrap();
        let link = utf8(&link).unwrap();
        for at in ["/usr/lib/", "/usr/share/../lib", link, "/usr", "/"] {
            let named = running(&[dir(at)]);
            assert!(!unread(vec![running(&[system.clone(), dir(at)])]), "{at}");
            assert!(!unread(vec![alone.clone(), named.clone()]), "{at}");
            assert!(!unread(vec![named, alone.clone()]), "{at}");
        }
    }

    /// A session resumed without the restriction that named a folder still
    /// has it searched.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sliced_ceiling_keeps_a_library_searched() {
        use crate::authority::grant::freeze::Selector;
        use crate::authority::grant::toolchains::Toolchain;
        use crate::authority::policy::{Meet, unsearched};
        use crate::test_helper::real;
        let system = running(&[Target::Select(Selector::Toolchain(Toolchain::System))]);
        let named = running(&[Target::Dir(absolute("/usr"))]);
        let narrowing = layer(Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        });
        for [first, second] in [[named.clone(), system.clone()], [system.clone(), named]] {
            let whole = stack([first, second, narrowing.clone()]);
            let recorded = whole.slice_from(whole.len() - 1);
            let resumed = stack([system.clone()]).meet(recorded);
            assert!(!unsearched(&resumed).contains(&real("/usr/lib")));
        }
    }

    /// The run place joins the read region, and nothing becomes writable.
    #[test]
    fn a_run_place_is_read_and_never_written() {
        let projection = project(authored(Some("/ral-test/w"), Some("/ral-test/bin")));
        let read = fs_read_paths(&projection.fs).expect("fs restricted");
        assert!(read.iter().any(|p| p == "/ral-test/bin"), "{read:?}");
        let lists = projection.fs.lists().expect("fs restricted");
        assert_eq!(lists.write, Vec::new());
    }

    /// The projection's read lists give the read table's verdict and witness,
    /// its dead allowances dropped.
    #[test]
    fn the_read_lists_judge_as_the_read_table() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = crate::test_helper::Tree::lay(tmp.path(), &["/w/a/f", "/w/secret/f", "/x/f"]);
        let at = |p: &str| absolute(tree.path(p));
        let grants = stack([layer(Grant {
            allow: Side {
                read: listed([at("/w"), at("/w/secret/f")]),
                ..Side::default()
            },
            deny: Side {
                read: listed([at("/w/secret")]),
                ..Side::default()
            },
        })]);
        let baseline = Baseline::default();
        let projection = super::SandboxProjection::of(&grants, &baseline, None).unwrap();
        let lists = projection.fs.lists().expect("fs restricted");
        let table = super::region(&grants, super::FsOp::Read, &baseline);
        assert!(
            table.live().count() < table.allows().count(),
            "a dead allowance"
        );
        for p in ["/w/a/f", "/w/secret/f", "/w/secret", "/x/f"] {
            let access = crate::test_helper::trace(tree.path(p));
            let s = crate::path::Subject::Access(&access);
            assert_eq!(lists.read_withheld(s), table.withheld(s), "{p}");
        }
    }

    /// The projection marks the baseline's live reads as tolerated, and no
    /// authored read: what a host keeps from this user is dropped, never a
    /// place the grant names.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_baselines_live_reads_alone_are_tolerated() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = crate::test_helper::Tree::lay(tmp.path(), &["/w/f", "/sys/f", "/etc/f"]);
        let at = |p: &str| GrantSpelling::new(&tree.at(p));
        let walked = |p: &str| {
            crate::authority::policy::FsAllow::Prefix(
                crate::authority::policy::GrantPath::<crate::path::Trace>::walk(at(p)).unwrap(),
            )
        };
        let baseline: Baseline = [walked("/sys"), walked("/etc")].into_iter().collect();
        let grants = stack([layer(Grant {
            allow: Side {
                read: listed([absolute(tree.path("/w"))]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(tree.path("/etc"))]),
                ..Side::default()
            },
        })]);
        let projection = super::SandboxProjection::of(&grants, &baseline, None).unwrap();
        let lists = projection.fs.lists().expect("fs restricted");
        assert_eq!(
            lists.tolerated,
            std::collections::BTreeSet::from([crate::test_helper::real(tree.path("/sys"))])
        );
    }

    /// Exec that denotes `t` projects as unrestricted, though its places
    /// still reach the read region.
    #[test]
    fn exec_that_denotes_top_is_unrestricted_and_its_places_still_read() {
        let mut grant = authored(Some("/ral-test/w"), Some("/ral-test/bin"));
        grant.allow.run.get_or_insert_default().push(Item::Any);
        let projection = project(grant);
        assert_eq!(projection.exec, ExecProjection::Unrestricted);
        let read = fs_read_paths(&projection.fs).expect("fs restricted");
        assert!(read.iter().any(|p| p == "/ral-test/bin"), "{read:?}");
    }

    /// A withheld GPU alone engages the sandbox, as `offline` does.
    #[test]
    fn a_withheld_gpu_alone_engages_the_sandbox() {
        let withheld = Grant {
            deny: Side {
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let engaged = super::SandboxProjection {
            gpu_withheld: true,
            ..super::SandboxProjection::default()
        };
        assert_eq!(project(withheld), engaged);
        assert!(!project(authored(Some("/ral-test/w"), None)).gpu_withheld);
    }

    /// Support reads a system script's interpreter where the fs grant names
    /// neither, with exec omitted or restricted to the script.
    #[cfg(unix)]
    #[test]
    fn live_support_reads_a_system_scripts_interpreter() {
        let Some((script, interp)) = crate::authority::sandbox::carriers::system_script() else {
            eprintln!("skipping: this host has no system script");
            return;
        };
        let only_script = Target::File(absolute(script.as_path()));
        for run in [None, Some(only_script)] {
            let mut grant = authored(Some("/ral-test/w"), None);
            grant.allow.run = run.and_then(|run| listed([run]));
            let stack = stack([layer(grant)]);
            let baseline = Baseline::of_host().expect("the host baseline resolves");
            let program =
                crate::authority::policy::Program::file(script.as_path()).expect("a script");
            let admitted = stack.admit(&baseline, program).expect("admitted");
            let rendered = super::SandboxProjection::of(&stack, &baseline, Some(&admitted))
                .expect("fs restricted")
                .fs
                .rendered()
                .expect("system paths render");
            let read = &rendered.lists().expect("fs restricted").read;
            let carried = read
                .iter()
                .any(|o| o.real.as_str() == utf8(interp.as_path()).unwrap());
            assert!(carried, "{interp} is not read: {read:?}");
        }
    }

    /// An exclusion on either axis, of the script or of its interpreter, leaves
    /// the interpreter out of the support.
    #[test]
    fn support_carries_no_interpreter_an_exclusion_covers() {
        let Some((script, interpreter)) = super::super::carriers::system_script() else {
            eprintln!("skipping: this host has no system script");
            return;
        };
        let program = crate::authority::policy::Program::file(script.as_path());
        let admitted = super::super::launch::admitted(program.unwrap());
        let carried = |exec: &[_], fs: &[_]| {
            let deny = |paths: &[&crate::path::RealPath]| {
                let paths = paths.iter().map(|p| absolute(p.as_path()));
                paths.collect::<Vec<_>>()
            };
            let grants = stack([layer(Grant {
                allow: Side {
                    read: listed([]),
                    run: listed([]),
                    ..Side::default()
                },
                deny: Side {
                    read: listed(deny(fs)),
                    run: listed(deny(exec).into_iter().map(Target::File)),
                    ..Side::default()
                },
            })]);
            let kernel = super::rules(&grants).for_kernel();
            let read = super::region(&grants, super::FsOp::Read, &Baseline::default());
            super::live_support(Some(&kernel), Some(&read), Some(&admitted)).contains(&interpreter)
        };
        assert!(carried(&[], &[]), "control");
        for denied in [&script, &interpreter] {
            assert!(!carried(&[denied], &[]), "exec excludes {denied}");
            assert!(!carried(&[], &[denied]), "fs excludes {denied}");
        }
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod windows_tests {
    /// Windows cannot withhold the GPU, so a frame that asks engages no sandbox
    /// and refuses nothing.
    #[test]
    fn a_withheld_gpu_engages_nothing_on_windows() {
        let layer = crate::test_helper::layer(crate::authority::grant::value::Grant {
            deny: crate::authority::grant::value::Side {
                gpu: Some(vec![crate::authority::grant::value::AnyWord::Any]),
                ..Default::default()
            },
            ..Default::default()
        });
        let projection =
            crate::test_helper::core_shell().with_layer(layer, |sh| sh.sandbox_projection());
        assert_eq!(projection, None);
    }
}
