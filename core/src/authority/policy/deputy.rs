//! What programs may write, crossed with what else is granted: the prefixes of a stack that are
//! runnable too, and the paths of a grant that were reached by way of what it lets be written.

use super::exec::{ExecAllow, ExecDeny, ExecRules, Subject::Program};
use super::fs::{FsAllow, FsRules, any};
use super::lattice::Extent;
use super::{Baseline, FsOp, GrantStack, Layer, Meet, region};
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
pub fn deputy_prefixes(stack: &GrantStack, baseline: &Baseline) -> Vec<GrantSpelling> {
    let writes = region(stack, FsOp::Write, baseline);
    if stack.exec_is_top() || writes == any() {
        return Vec::new();
    }
    let runs = stack.layers().map(|layer| runnable(&layer.run));
    let both = runs.fold(writes, Meet::meet);
    both.live()
        .filter_map(FsAllow::stated)
        .map(|prefix| prefix.written.clone())
        .collect()
}

/// One layer's runnable directories as an fs table: `any` program is `any`
/// file, a directory is its position, and an excluded directory carries its
/// holds.
fn runnable(exec: &ExecRules) -> FsRules {
    let allows = exec.0.allows().filter_map(|allow| match allow {
        ExecAllow::Any => Some(FsAllow::Any),
        ExecAllow::Dir(dir) | ExecAllow::Library(dir) => Some(FsAllow::Prefix(dir.clone())),
        ExecAllow::File { .. } | ExecAllow::Tool(_) | ExecAllow::Bundled => None,
    });
    let denies = exec.0.denies().filter_map(|deny| match deny {
        ExecDeny::Dir(dir) => Some(dir.clone()),
        ExecDeny::File(_) | ExecDeny::Name(_) | ExecDeny::Bundled => None,
    });
    FsRules::new(allows, denies)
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

/// What programs may write, as the paths of a grant are judged by it.
#[derive(Debug, Default)]
pub(crate) struct Rewritable {
    /// Where a link may be moved: by the grant's own programs, by those of the grants around it,
    /// or by an earlier run's.
    pub(crate) by_any: Vec<RealPath>,
    /// Where the grant's own programs may write, those around it allowing.
    pub(crate) by_own: Vec<RealPath>,
}

/// A path that a grant names: its side, its list there, whether the list means
/// all beneath it too, and where it lies.
type Named = (&'static str, &'static str, bool, Extent);

/// The paths that `layer` names, one that a list holds for what needs it too
/// under both; a denial names a link and where it leads.
fn named(layer: &Layer) -> Vec<Named> {
    let Layer { files, run, .. } = layer;
    let runs = run.0.allows().filter_map(|allow| match allow {
        ExecAllow::Dir(at) | ExecAllow::Library(at) => Some(("allow", "run", true, at)),
        ExecAllow::File { file, .. } => Some(("allow", "run", false, file)),
        ExecAllow::Any | ExecAllow::Tool(_) | ExecAllow::Bundled => None,
    });
    let runs_not = run.0.denies().filter_map(|deny| match deny {
        ExecDeny::Dir(at) => Some(("deny", "run", true, at)),
        ExecDeny::File(at) => Some(("deny", "run", false, at)),
        ExecDeny::Name(_) | ExecDeny::Bundled => None,
    });
    let places = [FsOp::Write, FsOp::Read].into_iter().flat_map(|op| {
        let stated = files.allows(op).filter_map(FsAllow::stated);
        stated.map(move |at| ("allow", op.into(), true, at))
    });
    let hides = [FsOp::Read, FsOp::Write].into_iter().flat_map(|op| {
        let denied = files.denies().filter(move |&(from, _)| from <= op);
        denied.map(move |(_, at)| ("deny", op.into(), true, at))
    });
    let allows = (places.chain(runs)).map(|(side, key, all, at)| (side, key, all, at.real.clone()));
    let denies = hides.chain(runs_not).flat_map(|(side, key, all, at)| {
        (at.real.evidence()).map(move |held| (side, key, all, Extent::from(held.trace())))
    });
    allows.chain(denies).collect()
}

/// Refuse a path of `layer` that something [`replaceable`] by any led to, unless
/// one that nothing such led to says as much.  What is read or run may lie where
/// the grant's own programs write, which choose it anyway.  `Err` is the path's
/// side, and why.
pub(crate) fn refuse_led(
    layer: &Layer,
    Rewritable { by_any, by_own }: &Rewritable,
) -> Result<(), (&'static str, GrantFailure)> {
    let named = named(layer);
    let led = |at: &Extent| replaceable(&at.passed, by_any).map(ToString::to_string);
    for (side, key, all, at) in &named {
        let says = |(on, said, whole, held): &Named| {
            (on, said) == (side, key)
                && held.contains(at.own())
                && (*whole || !all && held.position == at.position)
                && led(held).is_none()
        };
        let inside = |at: &RealPath| by_own.iter().any(|place| place.contains(at));
        let chosen =
            (*key == "run" || (*side, *key) == ("allow", "read")) && at.real().is_some_and(inside);
        // A denied program is denied by its very name too.
        let vetoed = (*side, *key, *all) == ("deny", "run", false)
            && layer.run.0.denies().any(|deny| {
                matches!(deny, ExecDeny::Name(_)) && deny.matches(Program(at.own())).is_some()
            });
        let Some(link) = led(at).filter(|_| !chosen && !vetoed && !named.iter().any(says)) else {
            continue;
        };
        let target = (at.real()).map_or_else(|| "/".into(), RealPath::to_string);
        let dir = *key == "run" && *all;
        let spell: fn(_) -> _ = if dir { Target::Dir } else { Target::File };
        let add = spell(PathBase::Absolute.path(&target));
        let add = format!("{side}: [{key}: [{add}]]");
        return Err((side, GrantFailure::Led { link, target, add }));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::deputy_prefixes;
    use crate::authority::grant::freeze::WrittenPath;
    use crate::authority::grant::value::{Grant, Item, Side, Target, listed};
    use crate::authority::policy::{Baseline, GrantStack};
    use crate::path::{GrantSpelling, shown};
    use crate::test_helper::{Tree, absolute, layer, stack};

    fn at(p: &str) -> WrittenPath {
        match p {
            "/" => absolute("/"),
            _ => absolute(Tree::nowhere().path(p)),
        }
    }

    fn exec(allow: &[&str], deny: &[&str]) -> Grant {
        let keys = |dirs: &[&str]| dirs.iter().map(|d| Target::Dir(at(d))).collect::<Vec<_>>();
        Grant {
            allow: Side {
                run: listed(keys(allow)),
                ..Side::default()
            },
            deny: Side {
                run: listed(keys(deny)),
                ..Side::default()
            },
        }
    }

    fn writing(mut grant: Grant, write: &[&str], deny: &[&str]) -> Grant {
        grant.allow.write = listed(write.iter().map(|p| at(p)));
        grant.deny.read = listed(deny.iter().map(|p| at(p)));
        grant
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
        let every = |deny: &[&str]| {
            let mut grant = writing(exec(&[], deny), &["/work"], &[]);
            grant.allow.run = Some(vec![Item::Any]);
            stack([layer(grant)])
        };
        assert_eq!(report(&every(&["/work/private"])), named(&["/work"]));
        assert_eq!(report(&every(&[])), named(&[]), "exec restricts nothing");
    }

    #[test]
    fn layers_fold_into_a_finding() {
        let runs = layer(exec(&["/x/bin"], &[]));
        let writes = layer(writing(Grant::default(), &["/x/bin"], &[]));
        let mut any = Grant::default();
        any.allow.run = Some(vec![Item::Any]);
        let every = layer(any);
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
            allow: Side {
                write: listed([absolute(&data)]),
                run: listed([Target::Dir(absolute(tree.path("/bin")))]),
                ..Side::default()
            },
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
                allow: Side {
                    run: listed(allow),
                    ..Side::default()
                },
                deny: Side {
                    run: listed(deny),
                    ..Side::default()
                },
            };
            let stack = stack([layer(writing(grant, &["/work"], &[]))]);
            assert_eq!(report(&stack).len(), found);
        }
    }
}
