//! At spawn, fold the same filesystem and exec tables the guard judges.
//! Launch support joins as allowances subject to all exclusions.

#[cfg(unix)]
use crate::authority::policy::Extent;
use crate::authority::policy::{
    Admitted, Baseline, ExecRules, FsAllow, FsOp, FsRules, Gpu, GrantPath, GrantStack, Join,
    KernelRules, Net, region, rules,
};
#[cfg(seccomp)]
use crate::authority::policy::{ExecDeny, KernelAllow, Meet};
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
/// an exclusion with the objects its walk held.  `A` names an allowance and
/// `X` an exclusion: [`FsAllow`] and `GrantPath<Excluded>` as folded, `Object` and
/// `Rendered` as rendered.  `P` holds the pins: `()` until rendered, so a
/// folded projection cannot carry any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsLists<A = FsAllow, X = GrantPath<Excluded>, P = ()> {
    /// The live read region: authored reads and writes, the run places, the
    /// live support and the [`Baseline`].
    pub(crate) read: Vec<A>,
    /// The live write prefixes.  Only prefixes: a place is never written.
    pub(crate) write: Vec<A>,
    pub(crate) deny: Vec<X>,
    /// Unix pins rendered exclusion ancestors within rendered write prefixes,
    /// including both surface and resolved chains, against rename and removal.
    pub(crate) pinned_dirs: P,
    /// The positions among `read` the [`Baseline`] supplies, which a host may
    /// keep from this user: Linux, opening what it shows, drops one it cannot.
    #[cfg(target_os = "linux")]
    pub(crate) tolerated: BTreeSet<RealPath>,
}

/// Empty under any naming: rules over no paths, the shape a backend falls back
/// to at the unrestricted top.  Hand-written because the derive would demand
/// `A: Default`.
impl<A, X, P: Default> Default for FsLists<A, X, P> {
    fn default() -> Self {
        Self {
            read: Vec::new(),
            write: Vec::new(),
            deny: Vec::new(),
            pinned_dirs: P::default(),
            #[cfg(target_os = "linux")]
            tolerated: BTreeSet::new(),
        }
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
        FsRules::new(self.read.iter().cloned(), self.deny.iter().cloned()).withheld(s)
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
pub enum FsProjection<A = FsAllow, X = GrantPath<Excluded>, P = ()> {
    #[cfg_attr(any(test, feature = "test-util"), default)]
    Unrestricted,
    Restricted(FsLists<A, X, P>),
}

impl<A, X, P> FsProjection<A, X, P> {
    /// The lists when restricted, `None` at the unrestricted top.
    pub(crate) fn lists(&self) -> Option<&FsLists<A, X, P>> {
        match self {
            Self::Unrestricted => None,
            Self::Restricted(r) => Some(r),
        }
    }
}

/// Exec rules for the kernel: the stack's table as the kernel holds it, its
/// support joined as allows ([`ExecRules::for_kernel`],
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
        let read = KernelRules::new(
            lists.read.iter().map(|allow| {
                KernelAllow::Dir(match allow {
                    FsAllow::Prefix(prefix) => prefix.real.clone(),
                    FsAllow::RunPlace(position) => Extent::Under {
                        position: position.clone(),
                        passed: Vec::new(),
                    },
                })
            }),
            lists.deny.iter().cloned().map(ExecDeny::Dir),
        );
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
/// in the launching process. Unlike a [`Grant<Resolved>`](crate::authority::policy::Grant<crate::authority::policy::Resolved>),
/// no further composition can widen it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxProjection<A = FsAllow, X = GrantPath<Excluded>, P = ()> {
    pub fs: FsProjection<A, X, P>,
    /// The stack's network veto; `None` is online.
    pub net: Option<Net>,
    /// The stack's GPU veto, where this host can withhold the GPU; `None`
    /// leaves it in reach.
    pub gpu: Option<Gpu>,
    pub(crate) exec: ExecProjection,
}

/// A projection with every fs name rendered and its pins derived: what a
/// Unix backend emits.
#[cfg(unix)]
pub(crate) type RenderedProjection = SandboxProjection<Object, Rendered, Vec<Rendered>>;
#[cfg(target_os = "linux")]
pub(crate) type RenderedFs = FsProjection<Object, Rendered, Vec<Rendered>>;
#[cfg(target_os = "macos")]
pub(crate) type RenderedLists = FsLists<Object, Rendered, Vec<Rendered>>;

#[cfg(any(test, feature = "test-util"))]
impl<A, X, P> Default for SandboxProjection<A, X, P> {
    fn default() -> Self {
        Self {
            fs: FsProjection::default(),
            net: None,
            gpu: None,
            exec: ExecProjection::default(),
        }
    }
}

impl SandboxProjection {
    /// Render resolved filesystem positions and derive pins from the rendered
    /// exclusion and write paths. Exec paths stay resolved for the backend.
    ///
    /// # Errors
    ///
    /// A name whose expansion cannot be spelled faithfully, as
    /// [`render_excluded`] refuses it.
    #[cfg(unix)]
    pub(crate) fn rendered(&self) -> Result<RenderedProjection, ProjectionFailure> {
        let Self { fs, net, gpu, exec } = self;
        let fs = match fs {
            FsProjection::Unrestricted => FsProjection::Unrestricted,
            FsProjection::Restricted(FsLists {
                read,
                write,
                deny,
                pinned_dirs: (),
                #[cfg(target_os = "linux")]
                tolerated,
            }) => {
                let positions: Vec<_> = (deny.iter())
                    .flat_map(|deny| deny.real.positions())
                    .collect();
                let prefixes: Vec<_> = (write.iter())
                    .map(|scope| {
                        scope
                            .real()
                            .map_or_else(RealPath::universal, RealPath::clone)
                    })
                    .collect();
                FsProjection::Restricted(FsLists {
                    read: objects(read)?,
                    pinned_dirs: pinned_dirs(&positions, &prefixes)?,
                    write: objects(write)?,
                    deny: render_excluded(&positions)?,
                    #[cfg(target_os = "linux")]
                    tolerated: tolerated.clone(),
                })
            }
        };
        Ok(SandboxProjection {
            fs,
            net: *net,
            gpu: *gpu,
            exec: exec.clone(),
        })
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
        // Both regions are present exactly when a layer supplies an fs axis.
        let regions = region(grants, FsOp::Read, baseline)
            .zip(region(grants, FsOp::Write, baseline))
            .filter(|_| !grants.fs_is_top());
        let net = grants.net();
        let gpu = grants
            .gpu()
            .filter(|_| crate::authority::sandbox::WITHHOLDS_GPU);

        // Attenuated exec is worth an OS sandbox exactly where a backend
        // carries the rules into the kernel, which is the backends' fact to
        // state and `authority::sandbox::EXEC_ENFORCED`'s to answer.  The in-process guard
        // runs on every platform regardless; the kernel layer is what sees the
        // re-execs it cannot (`sh -c`).
        let kernel = rules(grants.layers())
            .filter(|_| !grants.exec_is_top() && crate::authority::sandbox::EXEC_ENFORCED)
            .as_ref()
            .map(ExecRules::for_kernel);
        let exec_triggers_sandbox = kernel.is_some();

        if regions.is_none() && net.is_none() && gpu.is_none() && !exec_triggers_sandbox {
            return None;
        }

        #[cfg(unix)]
        let live = live_support(
            kernel.as_ref(),
            regions.as_ref().map(|(read, _)| read),
            admitted,
        );
        // No kernel exec layer to carry support for.
        #[cfg(windows)]
        let live = BTreeSet::<RealPath>::new();
        let exec = kernel.map_or(ExecProjection::Unrestricted, |kernel| {
            ExecProjection::Restricted(kernel.with_support(&live))
        });
        let fs = match regions {
            Some((read, write)) => {
                let read = read.join(FsRules::new(
                    live.iter().map(|s| FsAllow::RunPlace(s.clone())),
                    [],
                ));
                FsProjection::Restricted(FsLists {
                    read: read.live().cloned().collect(),
                    write: write.live().cloned().collect(),
                    // Both regions carry the same denies; a disk change between
                    // the two folds can only drop a write allow, which fails
                    // closed.
                    deny: read.denies().cloned().collect(),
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
        Some(Self { fs, net, gpu, exec })
    }
}

/// `scopes` as their objects, each frozen allowance by its real path.
#[cfg(unix)]
fn objects(scopes: &[FsAllow]) -> Result<Vec<Object>, ProjectionFailure> {
    let universal = RealPath::universal();
    let none: &[RealPath] = &[];
    let named = scopes.iter().map(|scope| match scope {
        FsAllow::Prefix(GrantPath {
            written,
            real: Extent::Under { position, passed },
        }) => (position, Some(written), passed.as_slice()),
        FsAllow::Prefix(GrantPath { written, .. }) => (&universal, Some(written), none),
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

    fn prefix(path: &str) -> FsAllow {
        FsAllow::Prefix(
            GrantPath::<Trace>::walk(GrantSpelling::from_surface(path)).expect("a prefix walks"),
        )
    }

    fn excluding(path: &str) -> GrantPath<Excluded> {
        GrantPath::<Excluded>::walk(GrantSpelling::from_surface(path)).expect("an exclusion walks")
    }

    fn projection(write: &[&str], deny: &[&str]) -> SandboxProjection {
        SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                write: write.iter().copied().map(prefix).collect(),
                deny: deny.iter().copied().map(excluding).collect(),
                ..FsLists::default()
            }),
            ..SandboxProjection::default()
        }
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
        let bin = GrantPath::<Trace>::walk(GrantSpelling::from_surface(&tree.at("/bin"))).unwrap();
        let deny = excluding(&tree.at("/bin/denied"));
        let support = trace(tree.path("/support")).real().clone();
        let fs = FsProjection::Restricted(FsLists {
            read: vec![FsAllow::Prefix(bin.clone()), FsAllow::RunPlace(support)],
            deny: vec![deny.clone()],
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
                    [KernelAllow::Dir(Extent::Everywhere)],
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

    /// The pins the traversal derives, through the real renderer.
    /// Containment, not equality: the renderer may add spellings.
    fn pinned(write: &[&str], deny: &[&str]) -> Vec<String> {
        let out = projection(write, deny)
            .rendered()
            .expect("ASCII paths render");
        let lists = out.fs.lists().expect("restricted in, restricted out");
        lists
            .pinned_dirs
            .iter()
            .map(|r| r.as_str().to_string())
            .collect()
    }

    /// The write prefix root is itself a proper ancestor of a deep-enough
    /// deny, so it is pinned alongside the two intermediate directories.
    #[test]
    fn pins_every_ancestor_within_the_write_prefix_including_its_root() {
        let dirs = pinned(&["/repo"], &["/repo/a/b/secret"]);
        for expect in ["/repo", "/repo/a", "/repo/a/b"] {
            assert!(dirs.iter().any(|d| d == expect), "got {dirs:?}");
        }
    }

    #[test]
    fn pins_nothing_when_no_write_prefix_covers_the_denys_chain() {
        assert_eq!(pinned(&[], &["/repo/.ssh/id_rsa"]), Vec::<String>::new());
    }

    #[test]
    fn pins_nothing_for_a_deny_outside_every_prefix() {
        assert_eq!(pinned(&["/repo"], &["/etc/secret"]), Vec::<String>::new());
    }

    /// An allowance renders as its frozen real path, and a prefix granted
    /// through a symlink never as the surface it was written by on macOS.
    #[test]
    fn an_allowance_renders_as_its_frozen_real_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::test_helper::real(tmp.path());
        let real = root.as_path().join("real");
        let link = root.as_path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let linked = FsAllow::Prefix(
            GrantPath::<Trace>::walk(GrantSpelling::from_surface(utf8(&link).unwrap()))
                .expect("a link walks"),
        );
        let projection = SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: vec![linked],
                ..FsLists::default()
            }),
            ..SandboxProjection::default()
        };
        let out = projection.rendered().expect("ASCII paths render");
        let lists = out.fs.lists().expect("restricted");
        let object = &lists.read[0];
        assert_eq!(object.real.as_str(), utf8(&real).unwrap());
        #[cfg(target_os = "macos")]
        assert!(object.names().all(|n| !n.as_str().contains("link")));
        #[cfg(target_os = "linux")]
        assert_eq!(object.spellings.len(), 1);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{ExecProjection, FsProjection};
    use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
    use crate::authority::policy::{Baseline, Gpu};
    #[cfg(target_os = "linux")]
    use crate::path::GrantSpelling;
    use crate::path::utf8;
    use crate::test_access::fs_read_paths;
    use crate::test_helper::{absolute, layer, stack};

    fn authored(read: Option<&str>, run: Option<&str>) -> Grant {
        Grant {
            fs: read.map(|w| FsTable {
                read: vec![absolute(w)],
                ..FsTable::default()
            }),
            exec: run.map(|dir| ExecTable {
                allow: vec![Target::Dir(absolute(dir))],
                ..ExecTable::default()
            }),
            ..Grant::default()
        }
    }

    fn project(base: Grant) -> super::SandboxProjection {
        project_layer(layer(base))
    }

    fn project_layer(
        base: crate::authority::policy::Grant<crate::authority::policy::Resolved>,
    ) -> super::SandboxProjection {
        crate::test_helper::core_shell()
            .with_layer(base, |sh| sh.sandbox_projection().expect("restricted"))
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
            fs: Some(FsTable {
                read: vec![at("/w"), at("/w/secret/f")],
                deny: vec![at("/w/secret")],
                ..FsTable::default()
            }),
            ..Grant::default()
        })]);
        let baseline = Baseline::default();
        let projection = super::SandboxProjection::of(&grants, &baseline, None).unwrap();
        let lists = projection.fs.lists().expect("fs restricted");
        let table = super::region(&grants, super::FsOp::Read, &baseline).unwrap();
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
        let at = |p: &str| GrantSpelling::from_surface(&tree.at(p));
        let walked = |p: &str| {
            crate::authority::policy::FsAllow::Prefix(
                crate::authority::policy::GrantPath::<crate::path::Trace>::walk(at(p)).unwrap(),
            )
        };
        let baseline: Baseline = [walked("/sys"), walked("/etc")].into_iter().collect();
        let grants = stack([layer(Grant {
            fs: Some(FsTable {
                read: vec![absolute(tree.path("/w"))],
                deny: vec![absolute(tree.path("/etc"))],
                ..FsTable::default()
            }),
            ..Grant::default()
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
        let every = layer(authored(Some("/ral-test/w"), Some("/ral-test/bin"))).with_every();
        let projection = project_layer(every);
        assert_eq!(projection.exec, ExecProjection::Unrestricted);
        let read = fs_read_paths(&projection.fs).expect("fs restricted");
        assert!(read.iter().any(|p| p == "/ral-test/bin"), "{read:?}");
    }

    /// A withheld GPU alone engages the sandbox, as `offline` does.
    #[test]
    fn a_withheld_gpu_alone_engages_the_sandbox() {
        let withheld = project(Grant {
            gpu: Some(Gpu::Withheld),
            ..Grant::default()
        });
        assert_eq!((withheld.gpu, withheld.net), (Some(Gpu::Withheld), None));
        assert_eq!(withheld.fs, FsProjection::Unrestricted);
        assert_eq!(withheld.exec, ExecProjection::Unrestricted);
        assert_eq!(project(authored(Some("/ral-test/w"), None)).gpu, None);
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
        let only_script = ExecTable {
            allow: vec![Target::File(absolute(script.as_path()))],
            ..ExecTable::default()
        };
        for exec in [None, Some(only_script)] {
            let stack = stack([layer(Grant {
                exec,
                ..authored(Some("/ral-test/w"), None)
            })]);
            let baseline = Baseline::of_host().expect("the host baseline resolves");
            let program =
                crate::authority::policy::Program::file(script.as_path().into()).expect("a script");
            let admitted = stack.admit(&baseline, program).expect("admitted");
            let rendered = super::SandboxProjection::of(&stack, &baseline, Some(&admitted))
                .expect("fs restricted")
                .rendered()
                .expect("system paths render");
            let read = &rendered.fs.lists().expect("fs restricted").read;
            let carried = read
                .iter()
                .any(|o| o.real.as_str() == utf8(interp.as_path()).unwrap());
            assert!(carried, "{interp} is not read: {read:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_excluded_system_seed_contributes_no_interpreter_on_either_axis() {
        let Some((script, interpreter)) = super::super::carriers::system_script() else {
            eprintln!("skipping: this host has no system script");
            return;
        };
        let baseline = Baseline::of_host().unwrap();
        let admitted = super::super::launch::admitted(
            crate::authority::policy::Program::file(script.as_path().into()).unwrap(),
        );
        assert!(super::live_support(None, None, Some(&admitted)).contains(&interpreter));
        for by_exec in [true, false] {
            let written = absolute(script.as_path());
            let caps = if by_exec {
                Grant {
                    exec: Some(ExecTable {
                        deny: vec![Target::File(written)],
                        ..ExecTable::default()
                    }),
                    ..Grant::default()
                }
            } else {
                Grant {
                    fs: Some(FsTable {
                        deny: vec![written],
                        ..FsTable::default()
                    }),
                    ..Grant::default()
                }
            };
            let grants = stack([layer(caps)]);
            let kernel = super::rules(grants.layers()).map(|exec| exec.for_kernel());
            let read = super::region(&grants, super::FsOp::Read, &baseline);
            let support = super::live_support(kernel.as_ref(), read.as_ref(), Some(&admitted));
            assert!(
                !support.contains(&interpreter),
                "excluded seed contributed {interpreter}: {support:?}"
            );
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
            gpu: Some(crate::authority::policy::Gpu::Withheld),
            ..Default::default()
        });
        let projection =
            crate::test_helper::core_shell().with_layer(layer, |sh| sh.sandbox_projection());
        assert_eq!(projection, None);
    }
}
