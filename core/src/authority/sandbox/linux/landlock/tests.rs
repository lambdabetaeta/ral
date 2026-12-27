use super::*;
use crate::authority::policy::{ExecAllow, ExecDeny, ExecRules, Extent, FsOp, GrantPath, Rule};
use crate::authority::sandbox::FsLists;
use crate::path::{Excluded, GrantSpelling, Trace, render_objects, render_real, utf8};
use crate::test_helper::{Tree, real, trace};
use rustix::fs::FileType;
use std::path::{Path, PathBuf};

/// The roots of an unrestricted fs.
fn whole() -> Vec<RealPath> {
    vec![real("/")]
}

/// What an unrestricted fs shows: [`whole`], masking nothing.
fn unmasked() -> Shown {
    Shown {
        binds: Vec::new(),
        tolerated: BTreeSet::new(),
        roots: whole(),
        denies: Vec::new(),
    }
}

fn wrapper_view(shown: &Shown) -> View<'_> {
    View::Wrapper {
        shown,
        writes: None,
    }
}

fn host_plan(exec: &ExecProjection, landlock: Landlock) -> Result<Option<(Rights, Scoped)>, Error> {
    plan(exec, landlock, wrapper_view(&unmasked()))
}

fn restricted() -> ExecProjection {
    ExecProjection::Restricted(KernelRules::default())
}

/// `rules` as the kernel holds them.
fn table_of(rules: &[Rule]) -> KernelRules {
    rules.iter().cloned().collect::<ExecRules>().for_kernel()
}

#[test]
fn only_the_two_absence_errnos_read_as_a_kernel_without_landlock() {
    assert_eq!(classify(5, 0), Landlock::At(Abi(5)));
    assert_eq!(classify(-1, libc::ENOSYS), Landlock::Absent);
    assert_eq!(classify(-1, libc::EOPNOTSUPP), Landlock::Absent);
    assert_eq!(
        classify(-1, libc::EPERM),
        Landlock::Unprobed(libc::EPERM),
        "a seccomp EPERM is not absence"
    );
}

/// Refuse a restricted exec projection without Landlock; refuse any projection if probing fails.
#[test]
fn an_exec_restricting_grant_is_refused_without_landlock() {
    let error = host_plan(&restricted(), Landlock::Absent)
        .expect_err("a restricted exec grant needs Landlock");
    let why = error.describe();
    assert!(
        error
            .reason
            .advice()
            .iter()
            .any(|advice| advice.contains("5.13"))
    );
    assert!(!why.contains("5.13"), "version guidance belongs to advice");
    assert!(error.plain().contains("5.13"));
    assert!(error.hints().is_empty(), "intrinsic advice is not stored");
    assert_eq!(
        host_plan(&ExecProjection::Unrestricted, Landlock::Absent).expect("nothing to enforce"),
        None
    );
    for exec in [restricted(), ExecProjection::Unrestricted] {
        let error = host_plan(&exec, Landlock::Unprobed(libc::EPERM))
            .expect_err("a failed probe is not a kernel without Landlock");
        assert_eq!(error.reason.advice(), [] as [String; 0]);
        assert!(!error.plain().contains("5.13"));
    }
}

/// What a view enters by the kernel's ABI, for a restricted exec and for an
/// unrestricted one: `Refer` rides every layer from ABI 2, or a cross-directory
/// rename would fail; scopes are the host's alone, a guest's jail having its own.
#[test]
fn a_layer_handles_what_its_view_and_its_kernel_need() {
    let (exec, refer) = (Rights::EXECUTE, Rights::EXECUTE | Rights::REFER);
    let unix = |rights| rights | Rights::RESOLVE_UNIX;
    let (none, scoped) = (Scoped::NONE, Scoped::ABSTRACT_UNIX_AND_SIGNAL);
    for (abi, restricts, open) in [
        (Abi::EXEC, (exec, none), None),
        (Abi::REFER, (refer, none), None),
        (Abi(5), (refer, none), None),
        (Abi::SCOPES, (refer, scoped), Some((Rights::REFER, scoped))),
        (Abi(8), (refer, scoped), Some((Rights::REFER, scoped))),
        (
            Abi::RESOLVE_UNIX,
            (unix(refer), scoped),
            Some((unix(Rights::REFER), scoped)),
        ),
        (
            Abi(10),
            (unix(refer), scoped),
            Some((unix(Rights::REFER), scoped)),
        ),
    ] {
        let shown = unmasked();
        let planned = |exec: &ExecProjection, view| plan(exec, Landlock::At(abi), view).unwrap();
        let host = wrapper_view(&shown);
        assert_eq!(planned(&restricted(), host), Some(restricts), "abi {abi}");
        assert_eq!(
            planned(&ExecProjection::Unrestricted, host),
            open,
            "abi {abi}"
        );
        #[cfg(seccomp)]
        {
            let unscoped = |(rights, _)| (rights, Scoped::NONE);
            let open = open.filter(|&(rights, _)| rights != Rights::REFER);
            let guest = |exec: &ExecProjection| planned(exec, View::Guest);
            assert_eq!(guest(&restricted()), Some(unscoped(restricts)), "abi {abi}");
            assert_eq!(
                guest(&ExecProjection::Unrestricted),
                open.map(unscoped),
                "abi {abi}"
            );
        }
    }
}

fn rule(position: &RealPath, dir: bool, allow: bool) -> Rule {
    let written = GrantSpelling::from_surface(utf8(position.as_path()).unwrap());
    let allowed = |written| GrantPath {
        written,
        real: Extent {
            position: Some(position.clone()),
            passed: Vec::new(),
        },
    };
    match (dir, allow) {
        (true, true) => Rule::Allow(ExecAllow::Dir(allowed(written))),
        (true, false) => Rule::Deny(Box::new(ExecDeny::Dir(
            GrantPath::<Excluded>::walk(written).expect("a directory walks"),
        ))),
        (false, true) => Rule::Allow(ExecAllow::File {
            file: allowed(written),
            found_as: None,
        }),
        (false, false) => Rule::Deny(Box::new(ExecDeny::File(
            GrantPath::<Excluded>::walk(written).expect("a file walks"),
        ))),
    }
}

fn allow(path: &Path, dir: bool) -> Rule {
    rule(&real(path), dir, true)
}

fn deny(path: &Path, dir: bool) -> Rule {
    rule(&real(path), dir, false)
}

fn veto(name: &str) -> Rule {
    Rule::Deny(Box::new(ExecDeny::Name(
        crate::authority::policy::Veto::of(name),
    )))
}

fn any() -> Rule {
    Rule::Allow(ExecAllow::Any)
}

fn root_dir() -> Rule {
    Rule::Allow(ExecAllow::Dir(
        GrantPath::<Trace>::walk(GrantSpelling::from_surface("/")).expect("the root walks"),
    ))
}

// ── Expansion ────────────────────────────────────────────────────────

/// Every regular file of [`tree`].
const FILES: [&str; 8] = ["a", "x", "n", "s/f", "s/t/g", "s/t/n", "sub/h", "sub/n"];

/// [`FILES`] under a real `d`.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp dir");
    let d = real(tmp.path()).as_path().join("d");
    for file in FILES {
        let path = d.join(file);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        std::fs::write(&path, "").expect("file");
    }
    (tmp, d)
}

/// What [`expand`] hands its sink, each handle checked against its name,
/// and whether it stands for a hierarchy.
fn expanded(rules: &[Rule], walks: bool) -> Result<BTreeSet<(PathBuf, bool)>, RulesetFailure> {
    expanded_masking(rules, &whole(), walks, &[])
}

fn expanded_masking(
    rules: &[Rule],
    roots: &[RealPath],
    walks: bool,
    masks: &[RealPath],
) -> Result<BTreeSet<(PathBuf, bool)>, RulesetFailure> {
    expanded_in(rules, &[], roots, walks, masks)
}

fn expanded_in(
    rules: &[Rule],
    unsearched: &[RealPath],
    roots: &[RealPath],
    walks: bool,
    masks: &[RealPath],
) -> Result<BTreeSet<(PathBuf, bool)>, RulesetFailure> {
    use super::super::shown::{Deny, DenyMask};
    use std::os::unix::fs::MetadataExt;
    let shown = Shown {
        roots: roots.to_vec(),
        denies: masks
            .iter()
            .map(|m| Deny {
                name: render_real(m).unwrap().into_iter().next().unwrap(),
                mask: DenyMask::EmptyDir,
                position: Some(m.clone()),
            })
            .collect(),
        ..unmasked()
    };
    let mut seen = BTreeSet::new();
    expand(
        &table_of(rules),
        unsearched,
        wrapper_view(&shown),
        &|_| Ok(walks),
        &mut |real, fd| {
            let path = real.as_path();
            let opened = rustix::fs::fstat(fd)?;
            assert_eq!(
                opened.st_ino,
                std::fs::symlink_metadata(path)?.ino(),
                "{real}"
            );
            let whole = FileType::from_raw_mode(opened.st_mode) == FileType::Directory;
            seen.insert((path.to_path_buf(), whole));
            Ok(())
        },
    )?;
    Ok(seen)
}

fn admits(d: &Path, admitted: &[(&str, bool)]) -> BTreeSet<(PathBuf, bool)> {
    (admitted.iter())
        .map(|&(rel, whole)| (d.join(rel), whole))
        .collect()
}

/// Each admit is the table's own verdict on a file the walk reached: a
/// denied file absent, a denied directory never entered and an allow
/// inside it no root (an exclusion is never reopened, §7.5), a vetoed
/// name absent wherever it lies.
#[test]
fn an_expansion_admits_exactly_what_the_table_allows() {
    let (_tmp, d) = tree();
    let rules = [
        allow(&d, true),
        deny(&d.join("x"), false),
        deny(&d.join("s"), true),
        allow(&d.join("s/t"), true),
        veto("n"),
    ];
    let table = table_of(&rules);
    let model: BTreeSet<_> = (FILES.iter())
        .map(|f| d.join(f))
        .filter(|f| {
            table
                .evidence(Subject::Program(crate::path::Subject::Position(&real(f))))
                .permits()
        })
        .map(|f| (f, false))
        .collect();
    assert_eq!(model, admits(&d, &[("a", false), ("sub/h", false)]));
    assert_eq!(expanded(&rules, true).expect("expands"), model);
}

/// Only the spine to a block is listed; every directory off it is one
/// rule, however much lies beneath.
#[test]
fn a_directory_with_no_block_beneath_it_is_one_whole_admit() {
    let (_tmp, d) = tree();
    assert_eq!(
        expanded(&[allow(&d, true)], true).expect("expands"),
        admits(&d, &[("", true)])
    );
    let spine = admits(
        &d,
        &[
            ("a", false),
            ("x", false),
            ("n", false),
            ("sub", true),
            ("s/t", true),
        ],
    );
    let rules = [allow(&d, true), deny(&d.join("s/f"), false)];
    assert_eq!(expanded(&rules, true).expect("expands"), spine);
}

/// Asserts whether each entry of `d` is admitted once `change` has run on the
/// disk the rules were walked on.
#[track_caller]
fn assert_admits_after(
    d: &Path,
    rules: &[Rule],
    change: impl FnOnce(),
    entries: &[(&str, bool, bool)],
) {
    change();
    let seen = expanded(rules, true).unwrap();
    for &(entry, whole, admitted) in entries {
        assert_eq!(
            seen.contains(&(d.join(entry), whole)),
            admitted,
            "{entry}: {seen:?}"
        );
    }
}

/// A deny holds every spelling of its name and its object under any name; a
/// file exclusion never judges a directory, which the table alone governs.
#[test]
fn a_deny_blocks_each_entry_it_holds_and_no_other() {
    let (_tmp, d) = tree();
    std::fs::hard_link(d.join("x"), d.join("alias")).unwrap();
    let rules = [
        allow(&d, true),
        deny(&d.join("x"), false),
        rule(trace(d.join("A")).real(), false, false),
        deny(&d.join("s"), false),
    ];
    let entries = [
        ("x", false, false),
        ("alias", false, false),
        ("a", false, false),
        ("n", false, true),
        ("s", true, true),
        ("sub", true, true),
    ];
    assert_admits_after(&d, &rules, || (), &entries);
}

/// A directory that held an exclusion when it was walked is listed wherever
/// it moves, whether the exclusion named the file, a link to it, or a name
/// that was absent; the file itself stays excluded where there was one.
#[test]
fn a_moved_exclusion_holding_directory_is_still_listed() {
    for (denied, holds) in [("s/f", true), ("link", true), ("s/absent/tool", false)] {
        let (_tmp, d) = tree();
        std::os::unix::fs::symlink("s/f", d.join("link")).unwrap();
        let written = GrantSpelling::from_path(&d.join(denied)).unwrap();
        let excluded = GrantPath::<Excluded>::walk(written).unwrap();
        let rules = [
            allow(&d, true),
            Rule::Deny(Box::new(ExecDeny::File(excluded))),
        ];
        let moved = || std::fs::rename(d.join("s"), d.join("moved")).unwrap();
        let entries = [
            ("moved", true, false),
            ("moved/f", false, !holds),
            ("moved/t", true, true),
        ];
        assert_admits_after(&d, &rules, moved, &entries);
    }
}

#[test]
fn a_recreated_excluded_directory_is_still_denied_by_name() {
    let (_tmp, d) = tree();
    let rules = [allow(&d, true), deny(&d.join("s"), true)];
    std::fs::rename(d.join("s"), d.join("moved")).unwrap();
    std::fs::create_dir(d.join("s")).unwrap();
    std::fs::write(d.join("s/new"), "").unwrap();
    let want = [("a", false), ("x", false), ("n", false), ("sub", true)];
    assert_eq!(expanded(&rules, true).unwrap(), admits(&d, &want));
}

/// A vetoed name in an unsearched directory is admitted with it, but never one
/// in another allowed directory within.
#[test]
fn an_unsearched_directory_is_walked_only_in_the_others_within() {
    let (_tmp, d) = tree();
    let of = |rules: &[Rule]| expanded_in(rules, &[real(&d)], &whole(), true, &[]).unwrap();
    let mut rules = vec![allow(&d, true), veto("n")];
    assert_eq!(of(&rules), admits(&d, &[("", true)]));
    rules.push(allow(&d.join("s/t"), true));
    let within = [("a", false), ("x", false), ("s/f", false), ("s/t/g", false)];
    let within = [&within[..], &[("sub", true)]].concat();
    assert_eq!(of(&rules), admits(&d, &within));
}

/// Where vetoes do not walk, a vetoed name costs no listing; where they
/// do, it is gone from every directory.
#[test]
fn a_veto_is_carried_only_where_vetoes_walk() {
    let (_tmp, d) = tree();
    std::fs::create_dir(d.join("clean")).unwrap();
    std::fs::write(d.join("clean/tool"), "").unwrap();
    let rules = [allow(&d, true), veto("n")];
    assert_eq!(
        expanded(&rules, false).expect("expands"),
        admits(&d, &[("", true)])
    );
    assert_eq!(
        expanded(&rules, true).expect("expands"),
        admits(
            &d,
            &[
                ("a", false),
                ("x", false),
                ("s/f", false),
                ("s/t/g", false),
                ("sub/h", false),
                ("clean", true)
            ]
        )
    );
}

#[test]
fn an_unreadable_directory_leaves_its_parent_unproven() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let d = real(tmp.path());
    let d = d.as_path();
    let unreadable = d.join("unreadable");
    std::fs::create_dir(&unreadable).unwrap();
    std::fs::write(unreadable.join("n"), "").unwrap();
    std::fs::write(d.join("sibling"), "").unwrap();
    let chmod = |mode| {
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    chmod(0o000);
    let result = expanded(&[allow(d, true), veto("n")], true);
    chmod(0o700);
    assert_eq!(result.expect("expands"), admits(d, &[("sibling", false)]));
}

/// The files `admit_files` admits for `rules`.
fn admitted_files(rules: &[Rule]) -> Result<BTreeSet<PathBuf>, RulesetFailure> {
    let mut seen = BTreeSet::new();
    admit_files(&table_of(rules), &mut |real, _| {
        seen.insert(real.as_path().to_path_buf());
        Ok(())
    })?;
    Ok(seen)
}

/// A file admit names that file alone: one since replaced by a directory
/// admits nothing beneath it, and an admit naming nothing is dropped.
#[test]
fn a_file_admit_admits_that_file_alone() {
    let (_tmp, d) = tree();
    let absent = |rel: &str, dir| rule(trace(d.join(rel)).real(), dir, true);
    let rules = [
        allow(&d.join("sub"), false),
        absent("gone", false),
        allow(&d.join("a"), false),
    ];
    assert_eq!(
        admitted_files(&rules).unwrap(),
        BTreeSet::from([d.join("a")])
    );
    assert_eq!(
        expanded(&[absent("gone", true)], true).unwrap(),
        BTreeSet::new()
    );
}

/// A moved exclusion refuses its object where it is listed and at an exact
/// allowance; a directory admitted whole is not listed, the declared residual.
#[test]
fn moved_exclusions_are_judged_when_enumerated_and_at_exact_allowances() {
    let (_tmp, d) = tree();
    let exclusion = deny(&d.join("x"), false);
    let trigger = rule(trace(d.join("sub/other")).real(), false, false);
    let exact = rule(trace(d.join("sub/x")).real(), false, true);
    let directory = allow(&d.join("sub"), true);
    std::fs::rename(d.join("x"), d.join("sub/x")).unwrap();
    let listed = expanded(&[directory.clone(), trigger, exclusion.clone()], true).unwrap();
    assert_eq!(listed, admits(&d, &[("sub/h", false), ("sub/n", false)]));
    assert_eq!(
        admitted_files(&[exact, exclusion.clone()]).unwrap(),
        BTreeSet::new()
    );
    let whole = expanded(&[directory, exclusion], true).unwrap();
    assert_eq!(whole, admits(&d, &[("sub", true)]));
}

/// A grant renders real paths, so a symlink at one now was planted since.
#[test]
fn a_root_now_a_symlink_refuses_the_expansion() {
    let (_tmp, d) = tree();
    let link = d.join("link");
    let trace = trace(&link);
    std::os::unix::fs::symlink(d.join("sub"), &link).expect("symlink");
    let refused = expanded(&[rule(trace.real(), true, true)], true);
    assert!(
        matches!(
            refused,
            Err(RulesetFailure::Open(
                crate::fact::ProjectionOpenFailure::Linked(_)
            ))
        ),
        "{refused:?}"
    );
}

#[test]
fn a_name_veto_walks_where_the_payload_cannot_write() {
    let tmp = tempfile::tempdir().unwrap();
    let d = open_dir_nofollow(&real(tmp.path())).unwrap().unwrap();
    let shown = unmasked();
    let table = table_of(&[rule(d.real(), true, true), veto("n")]);
    assert!(!admits_every(&table));
    let out = trace(d.real().as_path().join("out"));
    let alias = GrantSpelling::from_path(d.real().as_path()).unwrap();
    let writes = |place, spelling| render_objects([(place, spelling, &[][..])]).unwrap();
    for (aliases, writable) in [
        (Some(vec![]), false),
        (Some(writes(out.real(), None)), false),
        (Some(writes(d.real(), None)), true),
        (Some(writes(out.real(), Some(&alias))), true),
        (None, true),
    ] {
        let view = View::Wrapper {
            shown: &shown,
            writes: aliases.as_deref(),
        };
        assert_eq!(view.may_write(&d).unwrap(), writable);
        assert_eq!(vetoes_walk(&table, view)(&d).unwrap(), !writable);
    }
    for allow in [any(), root_dir()] {
        let every = table_of(&[allow, veto("n")]);
        let view = View::Wrapper {
            shown: &shown,
            writes: Some(&[]),
        };
        assert!(admits_every(&every));
        assert!(!vetoes_walk(&every, view)(&d).unwrap());
    }
}

/// Every directory admission is lowered onto the bind roots: a rule on
/// the directory where a root lies at or above it, one on each root
/// inside it, `Any` being every root.
#[test]
fn a_directory_admission_is_lowered_onto_the_bind_roots() {
    let nowhere = Tree::nowhere();
    let lowered = |rules: &[Rule], roots: &[&str]| {
        let roots: Vec<_> = roots
            .iter()
            .map(|r| trace(nowhere.path(r)).real().clone())
            .collect();
        let table = table_of(rules);
        let dirs = table
            .allowed_dirs()
            .chain(table.supports(Subject::Any).then(RealPath::universal));
        lowered(dirs, &roots)
            .iter()
            .map(|r| r.as_path().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    let at = |names: &[&str]| names.iter().map(|n| nowhere.at(n)).collect::<Vec<_>>();
    let tools = [rule(trace(nowhere.path("/tools")).real(), true, true)];
    assert_eq!(lowered(&tools, &["/"]), at(&["/tools"]), "a root above");
    assert_eq!(
        lowered(&tools, &["/tools"]),
        at(&["/tools"]),
        "a root at it"
    );
    assert_eq!(
        lowered(&tools, &["/tools/sub"]),
        at(&["/tools/sub"]),
        "a sub-bind"
    );
    assert_eq!(
        lowered(&tools, &["/", "/tools/sub", "/other"]),
        at(&["/tools", "/tools/sub"]),
        "above and inside, never beside"
    );
    assert!(lowered(&tools, &["/other"]).is_empty(), "not shown at all");
    assert_eq!(
        lowered(&[any()], &["/usr", "/work"]),
        at(&["/usr", "/work"]),
        "Any is every root"
    );
    assert_eq!(lowered(&[any()], &["/"]), at(&["/"]), "or `/` itself");
}

/// An `every` table whose exclusions are all name vetoes subtracts
/// nothing, so the kernel handles no exec for it and keeps its
/// scopes; one that excludes a path still does.
#[test]
fn an_every_table_with_only_name_vetoes_handles_no_exec() {
    let of = |rules: &[Rule]| ExecProjection::Restricted(table_of(rules));
    for allow in [any(), root_dir()] {
        let bare = of(&[allow, veto("rm")]);
        assert!(kernel_table(&bare).is_none());
        assert_eq!(
            host_plan(&bare, Landlock::At(Abi::SCOPES)).expect("plans"),
            Some((Rights::REFER, Scoped::ABSTRACT_UNIX_AND_SIGNAL))
        );
        assert_eq!(host_plan(&bare, Landlock::At(Abi(5))).expect("plans"), None);
        assert_eq!(
            host_plan(&bare, Landlock::Absent).expect("nothing to enforce"),
            None
        );
    }
    let x = trace(Tree::nowhere().path("/x"));
    let cut = of(&[any(), rule(x.real(), false, false)]);
    assert!(kernel_table(&cut).is_some());
    assert!(kernel_table(&of(&[rule(x.real(), true, true)])).is_some());
}

/// A bind root inside an admitted directory is a root of its own, and the
/// exclusions lying inside it are subtracted along its spine; one the
/// table excludes whole is no root.
#[test]
fn a_sub_bind_is_expanded_from_its_own_root() {
    let (_tmp, d) = tree();
    let sub = real(d.join("s"));
    let rules = [allow(&d, true), deny(&d.join("s/f"), false)];
    let seen = expanded_masking(&rules, std::slice::from_ref(&sub), true, &[]).expect("expands");
    assert_eq!(
        seen,
        admits(&d, &[("s/t", true)]),
        "the root `s`, less the file `s/f`, never `d` itself"
    );
    let rules = [allow(&d, true), deny(&d.join("s"), true)];
    let seen = expanded_masking(&rules, &[sub], true, &[]).expect("expands");
    assert!(seen.is_empty(), "an excluded root admits nothing: {seen:?}");
}

/// An fs-denied directory is a scratch tmpfs the payload may `chmod` open
/// and write, so no exec rule covers it from above: the admitted directory
/// is lowered to rules around it, and a mask at the root admits nothing.
#[test]
fn a_masked_directory_under_an_admitted_one_is_covered_by_no_rule() {
    let (_tmp, d) = tree();
    let mask = |rel: &str| vec![real(d.join(rel))];
    let rules = [allow(&d, true)];
    let seen = expanded_masking(&rules, &whole(), false, &mask("s")).expect("expands");
    assert_eq!(
        seen,
        admits(
            &d,
            &[("a", false), ("x", false), ("n", false), ("sub", true)]
        ),
        "everything but `s`, which the walk never enters"
    );
    let seen = expanded_masking(&rules, &[real(d.join("s"))], false, &mask("s")).expect("expands");
    assert!(seen.is_empty(), "a masked root admits nothing: {seen:?}");
}

fn socket_positions(fs: &FsProjection, view: View<'_>) -> BTreeSet<RealPath> {
    let mut seen = BTreeSet::new();
    admit_sockets(fs, view, &mut |at, _| {
        seen.insert(at.clone());
        Ok(())
    })
    .unwrap();
    seen
}

#[test]
fn only_stated_socket_writes_are_lowered_onto_the_bind_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let shown = Shown {
        roots: vec![real(tmp.path())],
        ..unmasked()
    };
    let view = wrapper_view(&shown);
    let everywhere = FsAllow::Prefix(GrantPath::everywhere());
    assert!(socket_positions(&FsProjection::Unrestricted, view).is_empty());
    let fs = |write| {
        FsProjection::Restricted(FsLists {
            read: vec![everywhere.clone()],
            write,
            ..FsLists::default()
        })
    };
    assert!(socket_positions(&fs(vec![]), view).is_empty());
    assert!(socket_positions(&fs(vec![FsAllow::Any]), view).is_empty());
    assert_eq!(
        socket_positions(&fs(vec![everywhere.clone()]), view),
        BTreeSet::from([real(tmp.path())])
    );
}

/// `any` file leaves the sockets open online, but those that a mask hides; with
/// the network denied, only a stated write opens one.
#[test]
fn any_file_opens_sockets_online_alone() {
    use crate::authority::grant::value::{Grant, Side, Whole, listed};
    use crate::authority::policy::Baseline;
    use crate::authority::sandbox::SandboxProjection;
    use crate::test_helper::{absolute, layer, stack};
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/denied/", "/stated/"]);
    let shown = Shown {
        roots: vec![real(tmp.path())],
        ..unmasked()
    };
    let sockets = |write: Option<&str>, offline: bool| {
        let grants = stack([layer(Grant {
            allow: Side {
                write: write.and_then(|at| listed([absolute(tree.path(at))])),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(tree.path("/denied"))]),
                net: offline.then(|| vec![Whole::Any]),
                ..Side::default()
            },
        })]);
        let projection = SandboxProjection::of(&grants, &Baseline::default(), None).unwrap();
        socket_positions(&projection.fs, wrapper_view(&shown))
    };
    assert_eq!(sockets(None, false), BTreeSet::from([real(tmp.path())]));
    assert!(sockets(None, true).is_empty());
    for offline in [false, true] {
        let stated = BTreeSet::from([real(tree.path("/stated"))]);
        assert_eq!(sockets(Some("/stated"), offline), stated);
    }
}

/// Under bwrap a mask hides a denied folder's sockets and a read-only bind does
/// not: a write place that holds a write denial admits none, and denying the
/// folder outright as well, in its layer or another, admits none again.
#[test]
fn a_write_denial_keeps_a_bind_wrapper_from_admitting_sockets() {
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::authority::policy::Baseline;
    use crate::authority::sandbox::SandboxProjection;
    use crate::test_helper::{absolute, layer, stack, writes_denied};
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/blocked/denied/", "/clear/"]);
    let shown = Shown {
        roots: vec![real(tmp.path())],
        ..unmasked()
    };
    let folder = tree.path("/blocked/denied");
    let writing = |deny: &[&Path]| {
        layer(Grant {
            allow: Side {
                write: listed(["/blocked", "/clear"].map(|p| absolute(tree.path(p)))),
                ..Side::default()
            },
            deny: Side {
                read: listed(deny.iter().map(absolute)),
                ..Side::default()
            },
        })
    };
    let [free, denied] = [&[][..], &[&*folder]].map(writing);
    let unwritten =
        |layer: crate::authority::policy::Layer| layer.extend(writes_denied(&[&folder]));
    let clear: &[&str] = &["/clear"];
    for (layers, admitted) in [
        (vec![denied.clone()], &["/blocked", "/clear"][..]),
        (vec![unwritten(free.clone())], clear),
        (vec![unwritten(denied.clone())], clear),
        (vec![unwritten(free), denied], clear),
    ] {
        let said = format!("{layers:?}");
        let projection = SandboxProjection::of(&stack(layers), &Baseline::default(), None);
        assert_eq!(
            socket_positions(&projection.unwrap().fs, wrapper_view(&shown)),
            admitted.iter().map(|p| real(tree.path(p))).collect(),
            "{said}"
        );
    }
}

fn write_prefix(path: &Path) -> FsAllow {
    FsAllow::Prefix(GrantPath::<Trace>::walk(GrantSpelling::from_path(path).unwrap()).unwrap())
}

#[cfg(seccomp)]
fn excluded(path: &Path) -> GrantPath<Excluded> {
    GrantPath::<Excluded>::walk(GrantSpelling::from_path(path).unwrap()).unwrap()
}

#[cfg(seccomp)]
#[test]
fn a_guest_write_overlapping_an_exclusion_admits_no_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/blocked/nested/deny", "/clear/file"]);
    let write = ["/blocked/nested", "/clear"].map(|name| write_prefix(&tree.path(name)));
    let clear = BTreeSet::from([real(tree.path("/clear"))]);
    for denied in [
        "/blocked/nested/deny",
        "/BLOCKED/nested/deny",
        "/blocked/nested/missing",
        "/blocked/nested",
        "/blocked",
    ] {
        let fs = FsProjection::Restricted(FsLists {
            write: write.to_vec(),
            deny: vec![(FsOp::Read, excluded(&tree.path(denied)))],
            ..FsLists::default()
        });
        assert_eq!(socket_positions(&fs, View::Guest), clear, "{denied}");
    }
}

#[cfg(seccomp)]
#[test]
fn guest_socket_admission_keeps_recorded_and_moved_native_exclusions() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    use std::{ffi::OsStr, fs};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let native = |name| root.join(OsStr::from_bytes(name));
    let old_target = root.join("old-target");
    let new_target = native(b"target-\xff");
    let clear = native(b"clear-\xfe");
    for dir in ["old-name", "new-name", "old-target"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::create_dir(&new_target).unwrap();
    fs::create_dir(&clear).unwrap();
    let target = old_target.join(OsStr::from_bytes(b"target-\xfd"));
    fs::write(&target, b"").unwrap();
    let named = root.join("old-name/link");
    symlink(&target, &named).unwrap();
    let deny = excluded(&named);
    fs::rename(named, root.join("new-name/link")).unwrap();
    fs::rename(&target, new_target.join(target.file_name().unwrap())).unwrap();
    symlink(&new_target, root.join("target-alias")).unwrap();
    symlink(&clear, root.join("clear-alias")).unwrap();
    let fs = FsProjection::Restricted(FsLists {
        write: [
            "old-name",
            "new-name",
            "old-target",
            "target-alias",
            "clear-alias",
        ]
        .map(|name| write_prefix(&root.join(name)))
        .to_vec(),
        deny: vec![(FsOp::Read, deny)],
        ..FsLists::default()
    });
    assert_eq!(
        socket_positions(&fs, View::Guest),
        BTreeSet::from([real(clear)])
    );
}

#[cfg(seccomp)]
#[test]
fn a_guest_trampoline_accepts_non_utf8_fs_positions() {
    use crate::authority::sandbox::launch::{Image, guest_trampolined};
    use crate::authority::sandbox::{SandboxProjection, reexec};
    use crate::process::Ownership;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    crate::require_landlock!(6);
    reexec::pin_self();
    let tmp = tempfile::tempdir().unwrap();
    let native = tmp.path().join(OsStr::from_bytes(b"read-\xff"));
    std::fs::create_dir(&native).unwrap();
    let projection = SandboxProjection {
        fs: FsProjection::Restricted(FsLists {
            read: vec![FsAllow::RunPlace(real(native))],
            ..FsLists::default()
        }),
        ..SandboxProjection::default()
    };
    assert!(projection.fs.rendered().is_err());
    guest_trampolined(
        &projection,
        &Image::Tool("basename".into()),
        &[],
        Ownership::Surrendered,
    )
    .expect("native bytes do not prevent guest launch setup");
}

#[test]
fn a_socket_write_grant_admits_only_its_opened_file() {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("socket");
    let _server = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let write = GrantPath::<Trace>::walk(GrantSpelling::from_path(&path).unwrap()).unwrap();
    let fs = FsProjection::Restricted(FsLists {
        write: vec![FsAllow::Prefix(write)],
        ..FsLists::default()
    });
    let mut seen = Vec::new();
    admit_sockets(&fs, wrapper_view(&unmasked()), &mut |at, fd| {
        let opened = rustix::fs::fstat(fd)?;
        assert_eq!(FileType::from_raw_mode(opened.st_mode), FileType::Socket);
        assert_eq!(opened.st_ino, std::fs::symlink_metadata(&path)?.ino());
        seen.push(at.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [real(&path)]);
}
