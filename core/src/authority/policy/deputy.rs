//! What programs may write, crossed with what else is granted: the prefixes of a stack that are
//! runnable too, and the paths of a grant that were reached by way of what it lets be written.

use super::exec::{ExecAllow, ExecDeny, ExecRules, Subject::Program};
use super::fs::{FsAllow, FsLayer, FsRules};
use super::lattice::{Extent, GrantPath};
use super::{Baseline, FsOp, Grant, GrantStack, Meet, Resolved, region};
use crate::authority::grant::freeze::PathBase;
use crate::authority::grant::value::Target;
use crate::fact::GrantFailure;
use crate::path::{GrantSpelling, RealPath};

/// The prefixes that are both exec-admitted and fs-writable under `stack`,
/// the live part of the meet of the two tables, each folded as the guard
/// folds it, so neither side's exclusions are lost.
///
/// No layer opining on fs writes, or no exec that restricts, yields no
/// finding: unrestricted is not "everything writable" or "everything
/// runnable".  A directory wholly excluded on either side holds
/// Both and is dropped; each writable island under a runnable directory is
/// reported.
///
/// # Panics
/// Never: past `exec_is_top`, some layer restricts exec.
pub fn deputy_prefixes(stack: &GrantStack, baseline: &Baseline) -> Vec<GrantSpelling> {
    if stack.exec_is_top() {
        return Vec::new();
    }
    let runs = (stack.exec().map(runnable).reduce(Meet::meet))
        .expect("an exec that restricts is some layer's");
    let Some(writes) = region(stack, FsOp::Write, baseline) else {
        return Vec::new();
    };
    let both = runs.meet(writes);
    both.live()
        .filter_map(|scope| match scope {
            FsAllow::Prefix(prefix) => Some(prefix.written.clone()),
            FsAllow::RunPlace(_) => None,
        })
        .collect()
}

/// One layer's runnable directories as an fs table: `every` and a directory
/// that holds everywhere are everywhere, a directory is its position, and
/// an excluded directory carries its holds.
fn runnable(exec: &ExecRules) -> FsRules {
    let allows = exec.0.allows().filter_map(|allow| match allow {
        ExecAllow::Any => Some(GrantPath::everywhere()),
        ExecAllow::Dir(dir) | ExecAllow::Library(dir) => Some(dir.clone()),
        ExecAllow::File { .. } | ExecAllow::Tool(_) | ExecAllow::Bundled => None,
    });
    let denies = exec.0.denies().filter_map(|deny| match deny {
        ExecDeny::Dir(dir) => Some(dir.clone()),
        ExecDeny::File(_) | ExecDeny::Name(_) | ExecDeny::Bundled => None,
    });
    FsRules::new(allows.map(FsAllow::Prefix), denies)
}

/// The first of `route`, what a walk passed, that a writer of `places` may
/// replace: it lies strictly inside one, whose own name is not its writer's.
pub(crate) fn replaceable<'a>(
    route: impl IntoIterator<Item = &'a RealPath>,
    places: &[RealPath],
) -> Option<&'a RealPath> {
    let inside = |at: &RealPath, p: &RealPath| p.contains_folded(at) && !at.contains_folded(p);
    (route.into_iter()).find(|at| places.iter().any(|p| inside(at, p)))
}

/// A path that a grant names: its axis, its list there, whether the list means
/// all beneath it too, and where it lies.
type Named = (&'static str, &'static str, bool, Extent);

/// The paths that `layer` names; a denial names a link and where it leads.
fn named(layer: &Grant<Resolved>) -> Vec<Named> {
    let (fs, exec) = (layer.fs().into_iter(), layer.exec().into_iter());
    let runs = (exec.clone().flat_map(|exec| exec.0.allows())).filter_map(|allow| match allow {
        ExecAllow::Dir(at) | ExecAllow::Library(at) => Some(("exec", "allow", true, at)),
        ExecAllow::File { file, .. } => Some(("exec", "allow", false, file)),
        ExecAllow::Any | ExecAllow::Tool(_) | ExecAllow::Bundled => None,
    });
    let runs_not = (exec.flat_map(|exec| exec.0.denies())).filter_map(|deny| match deny {
        ExecDeny::Dir(at) => Some(("exec", "deny", true, at)),
        ExecDeny::File(at) => Some(("exec", "deny", false, at)),
        ExecDeny::Name(_) | ExecDeny::Bundled => None,
    });
    let writes = fs.clone().flat_map(|fs| fs.allows(FsOp::Write));
    let reads = fs.clone().flat_map(|fs| fs.allows(FsOp::Read));
    let hides = fs.flat_map(FsLayer::denies).map(|(from, at)| {
        // A denial of writing alone says less, so excuses no outright denial.
        let list = match from {
            FsOp::Read => "deny",
            FsOp::Write => "deny write",
        };
        ("fs", list, true, at)
    });
    let allows = (writes.map(|at| ("fs", "write", true, at)))
        .chain(reads.map(|at| ("fs", "read", true, at)))
        .chain(runs)
        .map(|(axis, list, all, at)| (axis, list, all, at.real.clone()));
    let denies = hides.chain(runs_not).flat_map(|(axis, list, all, at)| {
        (at.real.evidence()).map(move |held| (axis, list, all, Extent::from(held.trace())))
    });
    allows.chain(denies).collect()
}

/// Refuse a path of `layer` that something [`replaceable`] in `places` led to,
/// unless one that nothing there led to says as much.  What is read or run may
/// lie in `places` itself, whose writer chooses it anyway.  `Err` is the path's
/// axis, and why.
pub(crate) fn refuse_led(
    layer: &Grant<Resolved>,
    places: &[RealPath],
) -> Result<(), (&'static str, GrantFailure)> {
    let named = named(layer);
    let led = |at: &Extent| replaceable(&at.passed, places).map(ToString::to_string);
    for (axis, list, all, at) in &named {
        let says = |(on, said, whole, held): &Named| {
            (on, said) == (axis, list)
                && held.contains(at.own())
                && (*whole || !all && held.position == at.position)
                && led(held).is_none()
        };
        let inside = |at: &RealPath| places.iter().any(|place| place.contains(at));
        let chosen = (*axis == "exec" || *list == "read") && at.real().is_some_and(inside);
        // A denied program is denied by its very name too.
        let vetoed = (*axis, *list, *all) == ("exec", "deny", false)
            && (layer.exec().into_iter().flat_map(|exec| exec.0.denies())).any(|deny| {
                matches!(deny, ExecDeny::Name(_)) && deny.matches(Program(at.own())).is_some()
            });
        let Some(link) = led(at).filter(|_| !chosen && !vetoed && !named.iter().any(says)) else {
            continue;
        };
        let target = (at.real()).map_or_else(|| "/".into(), RealPath::to_string);
        let dir = *axis == "exec" && *all;
        let spell: fn(_) -> _ = if dir { Target::Dir } else { Target::File };
        let add = spell(PathBase::Absolute.path(&target));
        let add = format!("{axis}: [{list}: [{add}]]");
        return Err((axis, GrantFailure::Led { link, target, add }));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::deputy_prefixes;
    use crate::authority::grant::freeze::WrittenPath;
    use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
    use crate::authority::policy::{Baseline, GrantStack, Resolved};
    use crate::path::{GrantSpelling, shown};
    use crate::test_helper::{Tree, absolute, layer, stack};

    fn at(p: &str) -> WrittenPath {
        match p {
            "/" => absolute("/"),
            _ => absolute(Tree::nowhere().path(p)),
        }
    }

    fn exec(allow: &[&str], deny: &[&str]) -> Grant {
        let keys = |dirs: &[&str]| dirs.iter().map(|d| Target::Dir(at(d))).collect();
        Grant {
            exec: Some(ExecTable {
                allow: keys(allow),
                deny: keys(deny),
            }),
            ..Grant::default()
        }
    }

    fn writing(grant: Grant, write: &[&str], deny: &[&str]) -> Grant {
        Grant {
            fs: Some(FsTable {
                write: write.iter().map(|p| at(p)).collect(),
                deny: deny.iter().map(|p| at(p)).collect(),
                ..FsTable::default()
            }),
            ..grant
        }
    }

    /// The finding as the audit shows it.
    fn report(stack: &GrantStack) -> Vec<String> {
        (deputy_prefixes(stack, &Baseline::default()).iter())
            .map(GrantSpelling::shown)
            .collect()
    }

    #[test]
    fn each_writable_and_runnable_prefix_is_found() {
        let named = |paths: &[&str]| -> Vec<String> {
            paths.iter().map(|p| shown(at(p).payload)).collect()
        };
        let work = || exec(&["/work"], &[]);
        for (grant, found) in [
            // The deeper of the two is what a write could drop a binary under.
            (
                writing(exec(&["/work/bin"], &[]), &["/work"], &[]),
                &["/work/bin"][..],
            ),
            (
                writing(work(), &["/work/a", "/work/b"], &[]),
                &["/work/a", "/work/b"],
            ),
            (
                writing(exec(&["/"], &[]), &["/a", "/b"], &[]),
                &["/a", "/b"],
            ),
            // An exclusion on either axis is kept.
            (writing(exec(&["/work"], &["/work"]), &["/work"], &[]), &[]),
            (writing(work(), &["/work"], &["/work"]), &[]),
            (writing(exec(&["/"], &["/work"]), &["/work/a"], &[]), &[]),
            // An fs with no opinion is not "everything writable".
            (work(), &[]),
        ] {
            assert_eq!(
                report(&stack([layer(grant.clone())])),
                named(found),
                "{grant:?}"
            );
        }
        let every =
            |deny: &[&str]| stack([layer(writing(exec(&[], deny), &["/work"], &[])).with_every()]);
        assert_eq!(report(&every(&["/work/private"])), named(&["/work"]));
        assert_eq!(report(&every(&[])), named(&[]), "exec restricts nothing");
    }

    #[test]
    fn layers_fold_into_a_finding() {
        let runs = layer(exec(&["/x/bin"], &[]));
        let writes = layer(writing(Grant::default(), &["/x/bin"], &[]));
        let every = Grant::<Resolved>::root().with_every();
        assert_eq!(report(&stack([writes.clone()])), [] as [String; 0]);
        assert_eq!(
            report(&stack([every, runs, writes])),
            [shown(at("/x/bin").payload)]
        );
    }

    #[test]
    fn symlinked_write_region_is_reported_via_resolved_form() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/bin/sub/"]);
        let (sub, data) = (tree.path("/bin/sub"), tree.path("/data"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sub, &data).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&sub, &data).unwrap();
        let grant = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Dir(absolute(tree.path("/bin")))],
                ..ExecTable::default()
            }),
            fs: Some(FsTable {
                write: vec![absolute(&data)],
                ..FsTable::default()
            }),
            ..Grant::default()
        };
        assert_eq!(report(&stack([layer(grant)])), [shown(&data)]);
    }

    /// A file or name key says nothing about a prefix a write could drop a
    /// binary under, whether it allows or excludes.
    #[test]
    fn only_directory_keys_are_runnable_prefixes() {
        let keys = || {
            vec![
                Target::File(at("/work/bin/tool")),
                Target::Name("tool".into()),
            ]
        };
        let dir = || vec![Target::Dir(at("/work/bin"))];
        for (allow, deny, found) in [(keys(), vec![], 0), (dir(), keys(), 1)] {
            let grant = Grant {
                exec: Some(ExecTable { allow, deny }),
                ..Grant::default()
            };
            let stack = stack([layer(writing(grant, &["/work"], &[]))]);
            assert_eq!(report(&stack).len(), found);
        }
    }
}
