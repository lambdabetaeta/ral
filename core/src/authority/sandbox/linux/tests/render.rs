use super::*;
use crate::test_helper::{Tree, real};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

fn lent(policy: &SandboxProjection, host: SandboxFeatures) -> (Binds, FdPlan) {
    let mut fds = FdPlan::default();
    let binds = Binds::open(&on(&stand_in(), host), plan(policy), &mut fds);
    (binds.expect("the binds open"), fds)
}

/// Render-only binds; their descriptors need not remain open.
fn binds(policy: &SandboxProjection) -> Binds {
    lent(policy, WHOLE).0
}

/// A slot holds its descriptor while the `FdPlan` is live.
fn stat_of(slot: FdSlot) -> rustix::fs::Stat {
    rustix::fs::stat(crate::path::proc_fd_path(slot.fd())).expect("stat the lent handle")
}

fn held_at(binds: &Binds, dest: &Path) -> rustix::fs::Stat {
    let (slot, _) = (binds.lent.iter())
        .find(|(_, bind)| Path::new(bind.dest.as_str()) == dest)
        .expect("a bind there");
    stat_of(*slot)
}

/// Reserved slots for a launch whose trampoline cannot run.
fn null_warrant() -> (FdPlan, Slots) {
    use std::os::fd::AsFd;
    let null = std::fs::File::open("/dev/null").expect("open /dev/null");
    let mut fds = FdPlan::default();
    let mut lend = || {
        fds.lend(null.as_fd(), crate::fact::ParcelRole::Warrant)
            .unwrap()
    };
    let slots = Slots {
        warrant: lend(),
        report: lend(),
        streams: None,
    };
    (fds, slots)
}

/// `policy`'s options over its own binds, started in `cwd`.
fn rendered(
    policy: &SandboxProjection,
    cwd: Option<&Path>,
    ownership: Ownership,
    host: &SandboxFeatures,
    gpu: &GpuNodes,
) -> Result<Vec<String>, crate::fact::ProjectionFailure> {
    let cwd = cwd.map(|dir| CwdPath::new(dir.into()).expect("absolute cwd"));
    let (binds, _fds) = lent(policy, host.clone());
    let options = bwrap_argv(policy, cwd.as_ref(), ownership, host, &binds, gpu, &[])?;
    Ok((options.iter())
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect())
}

fn options_on(host: &SandboxFeatures, policy: &SandboxProjection) -> Vec<String> {
    rendered(policy, None, Ownership::Kept, host, &GpuNodes::default()).expect("renders")
}

fn options_for(policy: &SandboxProjection) -> Vec<String> {
    options_on(&WHOLE, policy)
}

fn position_of(args: &[String], piece: &[&str]) -> Option<usize> {
    args.windows(piece.len()).position(|w| w == piece)
}

/// Where `op` mounts a lent handle at `dest`, whatever its slot.
fn bound(args: &[String], op: &str, dest: &Path) -> Option<usize> {
    (args.windows(3))
        .position(|w| w[0] == op && w[1].parse::<i32>().is_ok() && Path::new(&w[2]) == dest)
}

/// Where a denied file is masked by a node nothing may open.
fn node_mask(args: &[String], at: &Path) -> Option<usize> {
    position_of(args, &["--ro-bind", "/dev/null", at.to_str().unwrap()])
}

/// Where a denied directory is masked by a tmpfs nothing may write.
fn dir_mask(args: &[String], at: &Path) -> Option<usize> {
    position_of(args, &["--perms", "0000", "--tmpfs", at.to_str().unwrap()])
}

/// A deny is masked at the object it names, at every name a bind shows it by,
/// and after the binds; never at a link, which costs the whole launch.
#[test]
fn a_deny_is_masked_at_each_name_that_shows_its_object() {
    let ((_tmp, dir), (_beside, beside)) = (tmp(), tmp());
    let tree = Tree::lay(&dir, ["/real/file", "/real/folder/"]);
    let [real, file, folder] = ["/real", "/real/file", "/real/folder"].map(|p| tree.path(p));
    let (link, alias) = (beside.join("link"), tree.path("/alias"));
    symlink(&file, &link).unwrap();
    symlink("real", &alias).unwrap();

    let args = options_for(&deny_within(&dir, &[&link, &folder]));
    let shown = bound(&args, "--bind-fd", &dir).expect("the write prefix");
    assert!(
        node_mask(&args, &file).is_some_and(|mask| shown < mask),
        "{args:?}"
    );
    assert!(
        dir_mask(&args, &folder).is_some_and(|mask| shown < mask),
        "{args:?}"
    );
    assert!(!args.iter().any(|a| Path::new(a) == link), "{args:?}");

    let args = options_for(&restricted(&[], &[&alias], &[&file]));
    for name in [real.join("file"), alias.join("file")] {
        assert!(
            node_mask(&args, &name).is_some(),
            "{}: {args:?}",
            name.display()
        );
    }
}

/// A write denial adds read-only binds and nothing else: at every name that
/// shows what it names writable, after the pins and before `/proc`.
#[test]
fn a_write_denial_only_adds_read_only_binds_over_what_is_writable() {
    let (_tmp, dir) = tmp();
    let tree = Tree::lay(&dir, ["/real/sub/folder/", "/real/file", "/beside/"]);
    let [real, folder, file, beside] =
        ["/real", "/real/sub/folder", "/real/file", "/beside"].map(|p| tree.path(p));
    let alias = tree.path("/alias");
    symlink("real", &alias).unwrap();
    let absent = real.join("absent");

    let plain = restricted(&[&beside], &[&alias], &[]);
    let denying = writing_but(&[&beside], &[&alias], &[&folder, &file, &beside, &absent]);
    let [before, after] = [&plain, &denying].map(options_for);
    let proc = position_of(&after, &["--proc", "/proc"]).unwrap();
    for name in [real.join("sub/folder"), alias.join("sub/folder")]
        .into_iter()
        .chain([real.join("file"), alias.join("file")])
    {
        let sealed = bound(&after, "--ro-bind-fd", &name).expect("a read-only bind");
        assert!(
            bound(&after, "--bind-fd", &real) < Some(sealed) && sealed < proc,
            "{after:?}"
        );
    }
    for name in [&beside, &absent] {
        assert!(bound(&after, "--bind-fd", name).is_none(), "{after:?}");
    }
    let count = |args: &[String], op: &str| args.iter().filter(|a| *a == op).count();
    assert_eq!(
        count(&after, "--ro-bind-fd"),
        count(&before, "--ro-bind-fd") + 4
    );
    // The pins hold the folders above what is denied.
    assert_eq!(
        count(&after, "--bind-fd"),
        count(&before, "--bind-fd") + 2,
        "{after:?}"
    );
}

/// A mount over an absent name needs a mountpoint bwrap must `mkdir`: under a
/// read-only bind that kills the envelope, and under a writable one the deny
/// creates on the host the name it forbids.
#[test]
fn an_absent_deny_is_never_mounted_over() {
    let (_tmp, dir) = tmp();
    let absent = dir.join("absent");
    for policy in [
        restricted(&[&dir], &[], &[&absent]),
        restricted(&[], &[&dir], &[&absent]),
    ] {
        let args = options_for(&policy);
        assert!(
            !args.iter().any(|a| Path::new(a).starts_with(&absent)),
            "{args:?}"
        );
    }
}

/// What stands at a deny is read once, into the plan: a name whose kind
/// changes afterwards is masked by bwrap, and kept from Landlock, as it
/// stood then, so no scratch tmpfs Landlock admitted from above can exist.
#[test]
fn bwrap_and_landlock_take_each_denys_mask_from_one_read() {
    let (_tmp, dir) = tmp();
    let (was_dir, was_file) = (dir.join("was-dir"), dir.join("was-file"));
    std::fs::create_dir(&was_dir).unwrap();
    std::fs::write(&was_file, "x").unwrap();
    let policy = deny_within(&dir, &[&was_dir, &was_file]);
    let shown = plan(&policy);
    std::fs::remove_dir(&was_dir).unwrap();
    std::fs::write(&was_dir, "x").unwrap();
    std::fs::remove_file(&was_file).unwrap();
    std::fs::create_dir(&was_file).unwrap();
    assert_eq!(shown.scratch(), [real(&was_dir)]);
    let binds = Binds::open(&on(&stand_in(), WHOLE), shown, &mut FdPlan::default()).unwrap();
    let args = bwrap_argv(
        &policy,
        None,
        Ownership::Kept,
        &WHOLE,
        &binds,
        &GpuNodes::default(),
        &[],
    )
    .unwrap();
    let args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(dir_mask(&args, &was_dir).is_some() && node_mask(&args, &was_dir).is_none());
    assert!(node_mask(&args, &was_file).is_some() && dir_mask(&args, &was_file).is_none());
}

/// bwrap cannot `--chdir` into a name nothing mounted, so a cwd outside the
/// grant gets an empty unwritable directory, before the binds that may cover
/// it; the root, the scratch `/tmp` and an unrestricted envelope have one.
#[test]
fn a_cwd_outside_the_grant_is_stood_up_empty_and_unwritable() {
    let (_tmp, dir) = tmp();
    let granted = deny_within(&dir, &[]);
    for (policy, cwd, stood_up) in [
        (&granted, "/ral-ungranted/cwd", true),
        (&granted, "/", false),
        (&granted, "/tmp", false),
        (&unrestricted(), "/ral-ungranted/cwd", false),
    ] {
        let (kept, gpu) = (Ownership::Kept, GpuNodes::default());
        let args = rendered(policy, Some(Path::new(cwd)), kept, &WHOLE, &gpu).unwrap();
        assert!(position_of(&args, &["--chdir", cwd]).is_some(), "{args:?}");
        let empty = position_of(&args, &["--perms", "0555", "--tmpfs", cwd]);
        assert_eq!(empty.is_some(), stood_up, "{cwd}: {args:?}");
        assert!(empty.is_none_or(|empty| Some(empty) < bound(&args, "--bind-fd", &dir)));
    }
}

/// bwrap can neither `--chdir` into a mask nor pass through one, so a cwd at
/// or beneath a deny is refused naming both; a deny inside the cwd is ordinary.
#[test]
fn a_cwd_within_a_deny_is_refused_naming_both() {
    use crate::fact::ProjectionFailure::HiddenWorkingDirectory;
    let ((_tmp, dir), (_beside, beside)) = (tmp(), tmp());
    // A link inside the write prefix would be one the grant lets be moved.
    let (denied, inner, link) = (
        dir.join("secret"),
        dir.join("secret/inner"),
        beside.join("link"),
    );
    std::fs::create_dir_all(&inner).unwrap();
    symlink(&denied, &link).unwrap();
    for (deny, cwd, hidden) in [
        (&denied, &denied, true),
        (&denied, &inner, true),
        (&link, &inner, true),
        (&denied, &dir, false),
    ] {
        let policy = deny_within(&dir, &[deny]);
        let (kept, gpu) = (Ownership::Kept, GpuNodes::default());
        let refused = rendered(&policy, Some(cwd), kept, &WHOLE, &gpu).err();
        let expected = hidden.then(|| HiddenWorkingDirectory {
            cwd: cwd.to_str().unwrap().into(),
            exclusion: denied.to_str().unwrap().into(),
        });
        assert_eq!(refused, expected);
    }
}

/// bwrap starts the trampoline through the envelope's own `/proc`, so a deny
/// hiding it is refused; one inside it is a mask like any other.
#[test]
fn a_deny_that_hides_proc_is_refused() {
    for (denied, refused) in [("/proc", true), ("/proc/sys", false)] {
        let policy = restricted(&[], &[], &[Path::new(denied)]);
        let (kept, gpu) = (Ownership::Kept, GpuNodes::default());
        let args = rendered(&policy, None, kept, &WHOLE, &gpu);
        assert_eq!(args.is_err(), refused, "{denied}: {args:?}");
    }
}

/// The `Shown` binds beneath `dir`, by name relative to it, the baseline left
/// out.
fn shown_within(policy: &SandboxProjection, dir: &Path) -> Vec<(String, FsOp)> {
    let binds = binds(policy);
    let within = binds.layer(Layer::Shown).filter_map(|(_, bind)| {
        let name = Path::new(bind.dest.as_str()).strip_prefix(dir).ok()?;
        Some((name.to_str().unwrap().to_owned(), bind.op))
    });
    within.collect()
}

/// One bind per name the projection shows and no other bind does: an absent
/// prefix shows nothing, nor does a read or a run place within another bind;
/// a write within a read wins; a file mounts as a file; a run place outside
/// every prefix is shown.
#[test]
fn a_bind_is_opened_for_each_name_no_other_bind_shows() {
    let (_tmp, dir) = tmp();
    let tree = Tree::lay(
        &dir,
        ["/ro/inner/", "/ro/w/bin/", "/file", "/tools/", "/tool"],
    );
    let [ro, inner, w, file, absent] =
        ["/ro", "/ro/inner", "/ro/w", "/file", "/absent"].map(|p| tree.path(p));
    let mut policy = restricted(&[&ro, &inner, &file, &absent], &[&w], &[]);
    if let FsProjection::Restricted(lists) = &mut policy.fs {
        let places = ["/tools", "/tool", "/ro/w/bin"].map(|p| real(tree.path(p)));
        lists.read.extend(places.map(FsAllow::RunPlace));
    }
    assert_eq!(
        shown_within(&policy, &dir),
        [
            ("file", FsOp::Read),
            ("ro", FsOp::Read),
            ("tool", FsOp::Read),
            ("tools", FsOp::Read),
            ("ro/w", FsOp::Write),
        ]
        .map(|(name, op)| (name.to_owned(), op))
    );
    let (binds, _fds) = lent(&policy, WHOLE);
    for file in ["/file", "/tool"].map(|p| tree.path(p)) {
        let held = held_at(&binds, &file);
        assert_eq!(held.st_ino, std::fs::metadata(&file).unwrap().ino());
        assert!(rustix::fs::FileType::from_raw_mode(held.st_mode).is_file());
    }
}

/// A name through a symlink is shown at the object it reaches, and at itself
/// unless another bind shows the host's own link there; a write beneath it is
/// a mount of its own, which the read-only bind at the link does not cover.
#[test]
fn a_linked_prefix_shows_its_object_at_both_names() {
    use FsOp::{Read, Write};
    let (_tmp, dir) = tmp();
    std::fs::create_dir_all(dir.join("real/target")).unwrap();
    let link = dir.join("link");
    symlink("real", &link).unwrap();
    let both = [("link", Read), ("real", Read)];
    let beneath = [("link/target", Write), ("real/target", Write)];
    for (policy, mut want) in [
        (restricted(&[&link], &[], &[]), both.to_vec()),
        (restricted(&[&dir, &link], &[], &[]), vec![("", Read)]),
        (
            restricted(&[&link], &[&link.join("target")], &[]),
            [both, beneath].concat(),
        ),
    ] {
        let mut shown = shown_within(&policy, &dir);
        shown.sort();
        want.sort();
        let want: Vec<_> = want
            .into_iter()
            .map(|(name, op)| (name.to_owned(), op))
            .collect();
        assert_eq!(shown, want);
    }
}

/// A baseline path this user may not reach is left out, as an absent one is;
/// any other prefix the grant names is refused instead.
#[test]
fn an_unreachable_object_is_absent_only_where_no_grant_names_it() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, dir) = tmp();
    let locked = dir.join("locked");
    std::fs::create_dir_all(locked.join("inner")).unwrap();
    let inner = real(locked.join("inner"));
    let chmod = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    chmod(0o000);
    let [named, tolerated] = [false, true].map(|tolerated| open_object(&inner, tolerated));
    chmod(0o755);
    if named.is_ok() {
        eprintln!("skipping: this user reaches through a mode-0 directory");
        return;
    }
    assert!(named.is_err_and(|why| matches!(why,
        crate::fact::ProjectionFailure::Open(crate::fact::ProjectionOpenFailure::Failed { cause, .. })
        if matches!(cause.leaf.as_ref(), crate::fact::IoLeaf::Os(cause) if cause.kind == crate::fact::IoKind::PermissionDenied))));
    assert!(matches!(tolerated, Ok(None)));
}

/// The binds of a read of `data`, opened after `between` changed the disk
/// under the rendered plan.
fn opened_after(
    data: &Path,
    between: impl FnOnce(),
) -> Result<(Binds, FdPlan), crate::fact::LaunchFailure> {
    let rendered = restricted(&[data], &[], &[]).fs.rendered().unwrap();
    between();
    let mut fds = FdPlan::default();
    let shown = Shown::of(&rendered).expect("the plan builds");
    Binds::open(&on(&stand_in(), WHOLE), shown, &mut fds).map(|binds| (binds, fds))
}

/// A link at a rendered position, or on the way to it, would show its target:
/// it refuses the launch as a redirected allowance.
#[test]
fn a_prefix_whose_component_became_a_symlink_since_render_is_refused() {
    use crate::fact::{LaunchFailure, ProjectionFailure, ProjectionOpenFailure};
    for turned in ["parent", "parent/data"] {
        let (_tmp, dir) = tmp();
        let (data, turned) = (dir.join("parent/data"), dir.join(turned));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(dir.join("elsewhere/data")).unwrap();
        let opened = opened_after(&data, || {
            std::fs::rename(&turned, dir.join("moved")).unwrap();
            symlink(dir.join("elsewhere"), &turned).unwrap();
        });
        assert!(
            matches!(
                opened.err(),
                Some(LaunchFailure::Projection(ProjectionFailure::Open(
                    ProjectionOpenFailure::Linked(_)
                )))
            ),
            "{}",
            turned.display()
        );
    }
}

/// An allowance grants a position, so the launch mounts its current directory.
#[test]
fn a_directory_recreated_after_the_render_is_what_the_bind_holds() {
    let (_tmp, dir) = tmp();
    let data = dir.join("data");
    std::fs::create_dir(&data).unwrap();
    let before = std::fs::metadata(&data).unwrap().ino();
    let (binds, _fds) = opened_after(&data, || {
        std::fs::rename(&data, dir.join("old")).unwrap();
        std::fs::create_dir(&data).unwrap();
    })
    .unwrap();
    let held = held_at(&binds, &data).st_ino;
    assert_ne!(held, before, "the directory the grant named is gone");
    assert_eq!(held, std::fs::metadata(&data).unwrap().ino());
}

/// A pinned directory turned into a link since the render refuses the launch:
/// its pin would show the link's target on the deny's spine.  It is pinned,
/// not granted, so the refusal names no grant.
#[test]
fn a_pinned_directory_turned_link_refuses_the_launch() {
    let (_tmp, dir) = tmp();
    let (p, elsewhere) = (dir.join("p"), dir.join("elsewhere"));
    std::fs::create_dir_all(p.join("secret")).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    let rendered = deny_within(&dir, &[&p.join("secret")])
        .fs
        .rendered()
        .unwrap();
    std::fs::rename(&p, dir.join("moved")).unwrap();
    symlink(&elsewhere, &p).unwrap();
    assert_eq!(
        Shown::of(&rendered).err(),
        Some(crate::fact::ProjectionFailure::PinnedDirectoryRedirected {
            granted: crate::path::shown(&p),
            reached: crate::path::shown(&elsewhere),
        })
    );
}

/// Every handle by its slot, in layer order: the scratch `/tmp`; the
/// projection's view; each pinned directory onto itself; the envelope's own
/// `/proc` and `/dev`; what goes over everything, the cgroup tree and then the
/// pinned binaries read-only at their current names; then the masks.  No
/// source is a name bwrap resolves but `/dev/null`.
#[test]
fn every_bind_is_a_handle_by_slot_in_layer_order() {
    let (_tmp, dir) = tmp();
    let tree = Tree::lay(&dir, ["/w/p/secret"]);
    let (w, secret) = (tree.path("/w"), tree.path("/w/p/secret"));
    // One bind locks both pins: the stand-in is bwrap and the trampoline.
    let pin = stand_in()
        .names()
        .unwrap()
        .expect("the stand-in has a name");
    let policy = restricted(&[Path::new("/")], &[&w], &[&secret]);
    let args = options_for(&policy);
    let order = [
        position_of(&args, &["--tmpfs", "/tmp"]),
        bound(&args, "--ro-bind-fd", Path::new("/")),
        bound(&args, "--bind-fd", &w),
        bound(&args, "--bind-fd", &w.join("p")),
        position_of(&args, &["--proc", "/proc"]),
        position_of(&args, &["--dev", "/dev"]),
        bound(&args, "--ro-bind-fd", Path::new(CGROUP)),
        bound(&args, "--ro-bind-fd", &pin),
        node_mask(&args, &secret),
    ];
    assert!(
        order[0].is_some() && order.is_sorted(),
        "{order:?}: {args:?}"
    );

    let open = options_for(&unrestricted());
    let order = [
        position_of(&open, &["--dev-bind", "/", "/"]),
        position_of(&open, &["--proc", "/proc"]),
        bound(&open, "--ro-bind-fd", Path::new(CGROUP)),
        bound(&open, "--ro-bind-fd", &pin),
    ];
    assert!(
        order[0].is_some() && order.is_sorted(),
        "{order:?}: {open:?}"
    );
    for args in [&args, &open] {
        assert_eq!(args.iter().filter(|a| Path::new(a) == pin).count(), 1);
        let named = args.windows(2).filter(|w| w[0] == "--ro-bind");
        assert!(named.clone().all(|w| w[1] == "/dev/null"), "{args:?}");
        assert!(!args.iter().any(|a| a == "--bind"), "{args:?}");
    }
}

/// Each directory holding a deny in place, the write prefix's root included,
/// is bound writable onto itself: after the binds it pins, before `/proc` and
/// every mask.  A sibling off the spine gets no pin, nor does an absent
/// directory, whose mountpoint bwrap would make on the host.
#[test]
fn a_denys_spine_is_bound_onto_itself_between_the_binds_and_the_masks() {
    let (_tmp, dir) = tmp();
    let tree = Tree::lay(&dir, ["/p/secret/", "/q/"]);
    let [p, secret, sibling, absent] = ["/p", "/p/secret", "/q", "/absent"].map(|p| tree.path(p));
    let args = options_for(&deny_within(&dir, &[&secret, &absent.join("secret")]));
    let bound_at = |dest: &Path| -> Vec<usize> {
        (args.windows(3).enumerate())
            .filter(|(_, w)| w[0] == "--bind-fd" && Path::new(&w[2]) == dest)
            .map(|(at, _)| at)
            .collect()
    };
    let (shown_then_pinned, pinned) = (bound_at(&dir), bound_at(&p));
    assert_eq!((shown_then_pinned.len(), pinned.len()), (2, 1), "{args:?}");
    let proc = position_of(&args, &["--proc", "/proc"]).unwrap();
    let mask = dir_mask(&args, &secret).expect("the deny's mask");
    let order = [shown_then_pinned, pinned, vec![proc, mask]].concat();
    assert!(order.is_sorted(), "{order:?}: {args:?}");
    assert_eq!(bound_at(&sibling), [0; 0], "{args:?}");
    assert!(
        !args.iter().any(|a| Path::new(a).starts_with(&absent)),
        "{args:?}"
    );
    assert!(!absent.exists());
}

#[test]
fn cgroup_masks_follow_the_tree_shown_by_the_overlaid_bind() {
    use crate::path::render_real;
    let object = |path: &str| {
        let position = crate::test_helper::trace(path).real().clone();
        let name = render_real(&position).unwrap().remove(0);
        (position, name)
    };
    let name = |path: &str| object(path).1;
    let slot = FdSlot::parse("98", crate::fact::HandoffField::Warrant).unwrap();
    let binds = Binds {
        lent: vec![
            (
                slot,
                Bind::read_only(Layer::Shown, name("/sys"), object("/sys")),
            ),
            (
                slot,
                Bind::read_only(Layer::Over, name(CGROUP), object("/sys/fs/cgroup/ral")),
            ),
        ],
        denies: Vec::new(),
    };
    for (denied, shown) in [
        ("/sys/fs/cgroup/other/cgroup.procs", None),
        (
            "/sys/fs/cgroup/ral/cgroup.procs",
            Some("/sys/fs/cgroup/cgroup.procs"),
        ),
        ("/sys/devices", Some("/sys/devices")),
    ] {
        let names = binds.names(&name(denied));
        assert_eq!(
            names,
            shown.map(name).into_iter().collect::<Vec<_>>(),
            "{denied}"
        );
    }
}

/// The fallback is the same `/dev`, only where the host refuses one, and
/// without a devpts: neither the host's terminals nor its ptmx.
#[test]
fn a_host_that_refuses_dev_gets_the_same_shape_by_hand() {
    let (_tmp, dir) = tmp();
    let host = SandboxFeatures {
        virtual_dev: false,
        ..WHOLE
    };
    let args = options_on(&host, &deny_within(&dir, &[]));
    assert!(position_of(&args, &["--dev", "/dev"]).is_none(), "{args:?}");
    let dev = position_of(&args, &["--tmpfs", "/dev"]).expect("a /dev to fill");
    let shm = position_of(&args, &["--tmpfs", "/dev/shm"]).expect("a fresh /dev/shm");
    assert!(dev < shm, "/dev's tmpfs would bury /dev/shm's: {args:?}");
    for piece in [
        ["--dev-bind", "/dev/null", "/dev/null"],
        ["--dev-bind", "/dev/urandom", "/dev/urandom"],
        ["--symlink", "/proc/self/fd/1", "/dev/stdout"],
    ] {
        assert!(position_of(&args, &piece).is_some(), "{piece:?}: {args:?}");
    }
    let devpts = |arg: &String| arg.starts_with("/dev/pts") || arg == "/dev/ptmx";
    assert!(!args.iter().any(devpts), "{args:?}");
}

/// `policy` on a host with a GPU, as discovery would find it.
fn with_gpu(policy: SandboxProjection, gpu_withheld: bool) -> Vec<String> {
    let nodes = GpuNodes {
        dri: true,
        render: vec!["/dev/dri/renderD128".into()],
        nodes: vec!["/dev/nvidia0".into(), "/dev/nvidiactl".into()],
        devices: vec!["/sys/devices/pci0000:00/0000:00:02.0".into()],
    };
    let policy = SandboxProjection {
        gpu_withheld,
        ..policy
    };
    rendered(&policy, None, Ownership::Kept, &WHOLE, &nodes).expect("renders")
}

fn mentions(args: &[String], parts: &[&str]) -> bool {
    args.iter()
        .any(|arg| parts.iter().any(|part| arg.contains(part)))
}

/// Left on, the GPU enters the envelope's own `/dev` and `/sys`, never a
/// `card*`; withheld, none of it does.
#[test]
fn a_restricted_wrapper_shows_the_gpu_only_where_left_on() {
    let (_tmp, dir) = tmp();
    let policy = || restricted(&[], &[&dir], &[]);
    let on = with_gpu(policy(), false);
    let dev = position_of(&on, &["--dev", "/dev"]).expect("the envelope's /dev");
    for (op, node) in [
        ("--dev-bind-try", "/dev/dri/renderD128"),
        ("--dev-bind-try", "/dev/nvidiactl"),
        ("--ro-bind-try", "/sys/class/drm"),
        ("--ro-bind-try", "/sys/devices/pci0000:00/0000:00:02.0"),
    ] {
        let at = position_of(&on, &[op, node, node]);
        assert!(at.is_some_and(|at| dev < at), "{node}: {on:?}");
    }
    assert!(!mentions(&on, &["card"]), "{on:?}");
    let off = with_gpu(policy(), true);
    assert!(
        !mentions(&off, &["renderD", "nvidia", "/sys/class/drm"]),
        "{off:?}"
    );
}

/// Over the host's `/dev` and `/sys`, a withheld GPU is masked; left on, it is untouched.
#[test]
fn an_unrestricted_wrapper_masks_a_withheld_gpu() {
    let on = with_gpu(unrestricted(), false);
    assert!(
        !mentions(&on, &["nvidia", "/dev/dri", "/sys/class", "/sys/devices"]),
        "{on:?}"
    );
    let off = with_gpu(unrestricted(), true);
    let root = position_of(&off, &["--dev-bind", "/", "/"]);
    assert!(root.is_some(), "{off:?}");
    for mask in [
        dir_mask(&off, Path::new("/dev/dri")),
        node_mask(&off, Path::new("/dev/nvidia0")),
        node_mask(&off, Path::new("/dev/nvidiactl")),
        dir_mask(&off, Path::new("/sys/class/drm")),
        dir_mask(&off, Path::new("/sys/devices/pci0000:00/0000:00:02.0")),
    ] {
        assert!(mask.is_some() && root < mask, "{off:?}");
    }
}

/// The pid and cgroup namespaces follow the host fact each, the others are on
/// every envelope, and only a kept child's is tied to our death.
#[test]
fn only_the_death_tie_distinguishes_a_surrendered_launch() {
    let (_tmp, dir) = tmp();
    let masked = SandboxFeatures {
        private_pids: false,
        private_cgroup: false,
        ..WHOLE
    };
    for (host, probed) in [(WHOLE, true), (masked, false)] {
        for policy in [unrestricted(), deny_within(&dir, &[])] {
            let binds = binds(&policy);
            let [mut kept, surrendered] = [Ownership::Kept, Ownership::Surrendered].map(|owned| {
                bwrap_argv(
                    &policy,
                    None,
                    owned,
                    &host,
                    &binds,
                    &GpuNodes::default(),
                    &[],
                )
                .unwrap()
            });
            for (flag, present) in [
                ("--unshare-ipc", true),
                ("--unshare-uts", true),
                ("--unshare-pid", probed),
                ("--unshare-cgroup", probed),
                ("--die-with-parent", true),
            ] {
                assert_eq!(kept.iter().any(|a| a == flag), present, "{flag}: {kept:?}");
            }
            kept.retain(|a| a != "--die-with-parent");
            assert_eq!(kept, surrendered);
        }
    }
}

/// `/sys` describes the host, so only what sizes a program is bound, and the
/// cgroup tree goes on last as the payload's own: under the namespace its
/// `/proc/self/cgroup` reads `0::/`, and a tree rooted anywhere else answers
/// that path with somebody else's limits.
#[test]
fn sys_is_narrowed_to_what_sizes_a_program_and_the_cgroup_tree_is_the_payloads() {
    let (_tmp, dir) = tmp();
    let own = format!("{CGROUP}{}", own_cgroup().expect("a cgroup2 host"));
    let shared = || SandboxFeatures {
        private_cgroup: false,
        ..WHOLE
    };
    for (policy, host, tree) in [
        (unrestricted(), WHOLE, own.as_str()),
        (deny_within(&dir, &[]), WHOLE, &own),
        (deny_within(&dir, &[]), shared(), CGROUP),
    ] {
        let (binds, _fds) = lent(&policy, host);
        let held = held_at(&binds, Path::new(CGROUP)).st_ino;
        assert_eq!(held, std::fs::metadata(tree).unwrap().ino(), "{tree}");
    }
    let args = options_for(&deny_within(&dir, &[]));
    let bound = |at| bound(&args, "--ro-bind-fd", Path::new(at)).is_some();
    assert!(
        !bound("/sys") && bound("/sys/devices/system/cpu"),
        "{args:?}"
    );
}

/// The launcher is the file pinned at boot, named by descriptor: no `PATH`
/// has any say in what runs.  Its own argv names, each by the slot it was
/// lent at, the parcel its options arrive in, the trampoline, which is ral's
/// pin, the warrant and report, and the payload's streams.
#[test]
fn the_launcher_is_the_pinned_bwrap() {
    let (pin, policy) = (stand_in(), unrestricted());
    let (fds, slots) = null_warrant();
    let env = on(&pin, WHOLE);
    let (cmd, _streams, _diagnostics, _evidence) = bwrap_command(
        &env,
        plan(&policy),
        fds,
        slots,
        None,
        &policy,
        None,
        Ownership::Kept,
    )
    .expect("ASCII paths render");
    assert!(
        cmd.get_program()
            .to_string_lossy()
            .starts_with("/proc/self/fd/")
    );
    let args: Vec<_> = (cmd.get_args())
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let [
        opt,
        options,
        dashes,
        trampoline,
        flag,
        warrant,
        report,
        streams @ ..,
    ] = &args[..]
    else {
        panic!("not a bwrap warrant launch: {args:?}");
    };
    assert_eq!(
        [opt, dashes, flag, warrant, report],
        [
            "--args",
            "--",
            Role::Warrant.flag(),
            &slots.warrant.to_string(),
            &slots.report.to_string()
        ]
    );
    let slot = |at: &str| {
        FdSlot::parse(at, crate::fact::HandoffField::Warrant)
            .unwrap_or_else(|why| panic!("{at}: {why:?}"))
    };
    assert_eq!(streams.len(), 3);
    assert!(streams.iter().all(|at| slot(at).fd() >= FdSlot::FIRST));
    let parcel = std::fs::read(crate::path::proc_fd_path(slot(options).fd())).unwrap();
    assert!(parcel.starts_with(b"--new-session\0"), "{parcel:?}");
    let lent = stat_of(slot(trampoline.strip_prefix("/proc/self/fd/").unwrap()));
    let pinned = rustix::fs::fstat(pin.fd()).expect("fstat the pin");
    assert_eq!((lent.st_dev, lent.st_ino), (pinned.st_dev, pinned.st_ino));
}

#[test]
fn projection_open_errors_keep_custom_io_causes_before_os_fallback() {
    use crate::fact::{IoCause, IoLeaf, PathIoLeaf, ProjectionOpenFailure};
    let cause = IoCause::new(IoLeaf::Path(PathIoLeaf::NotHeld));
    let failure = super::super::shown::open_failure(
        crate::test_helper::trace("/fixture").real(),
        &std::io::Error::other(cause.clone()),
    );
    assert!(
        matches!(failure, ProjectionOpenFailure::Failed { path, cause: actual }
        if path == "/fixture" && *actual == cause)
    );
}
