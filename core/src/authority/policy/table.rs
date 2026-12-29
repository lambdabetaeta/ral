//! Authority as a table of scoped evidence.
//!
//! A [`Table`] is two sets, one polarity each, and denotes a function from
//! subjects to [`Evidence`]: a subject has positive evidence where some
//! allowance contains it as stored, and negative evidence where some exclusion
//! matches it under any spelling of its name.  Nothing is ranked: an exclusion
//! beats every allowance, and only [`Evidence::permits`] closes a gap.  The fs
//! [`FsRules`](super::fs::FsRules), the table inside
//! [`ExecRules`](super::exec::ExecRules) and
//! [`Privileges`](super::lattice::Privileges) are its instances.

use super::{Evidence, Join, Meet};
use crate::data::datum::Datum;
use crate::path::MatchedBy;
use std::collections::BTreeSet;
use std::fmt::Debug;

/// A positive scope: positional, names as stored.
///
/// The meet is exact under three obligations:
///
/// - every allowance contains its own subject;
/// - two allowances with a common subject are nested;
/// - `own()` detects containment: if `a` contains `k.own()` and `k` contains
///   `s`, then `a` contains `s`.
///
/// A future allowance that does not nest needs an explicit intersection before
/// it is added.
pub(crate) trait Allows: Ord + Clone + Debug {
    type Subject<'a>: Copy
    where
        Self: 'a;
    fn contains(&self, s: Self::Subject<'_>) -> bool;
    /// The subject this scope is itself judged at.  A scope that holds
    /// everywhere is judged at the universal subject, which only a scope that
    /// holds everywhere contains: so it survives a meet only with a table that
    /// also holds everywhere, as the root prefix does.
    fn own(&self) -> Self::Subject<'_>;
    /// Whether a join that holds `self` has no use for `other`.
    fn absorbs(&self, _other: &Self) -> bool {
        false
    }
}

/// A negative scope: any spelling of a name.
pub(crate) trait Denies<A: Allows>: Ord + Clone + Debug {
    fn matches(&self, s: A::Subject<'_>) -> Option<MatchedBy>;
}

/// Why a supplied table refuses a subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Withheld<D> {
    /// No allowance contains it.
    MissingAllowance,
    /// An exclusion matches it, `matched_by` the least way any does.  Boxed:
    /// an exclusion holds its walks, which a refusal passes by value.
    Excluded {
        scope: Box<D>,
        matched_by: MatchedBy,
    },
}

/// Allowances and exclusions, each a set.  Bounds sit on the impls, not the
/// struct, so the derives bound nothing but the keys.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub(crate) struct Table<A: Ord, D: Ord> {
    allows: BTreeSet<A>,
    denies: BTreeSet<D>,
}

impl<A: Ord, D: Ord> Default for Table<A, D> {
    fn default() -> Self {
        Self {
            allows: BTreeSet::new(),
            denies: BTreeSet::new(),
        }
    }
}

impl<A: Ord, D: Ord> Table<A, D> {
    pub(crate) fn new(
        allows: impl IntoIterator<Item = A>,
        denies: impl IntoIterator<Item = D>,
    ) -> Self {
        Self {
            allows: allows.into_iter().collect(),
            denies: denies.into_iter().collect(),
        }
    }

    pub(crate) fn allows(&self) -> impl Iterator<Item = &A> {
        self.allows.iter()
    }

    pub(crate) fn denies(&self) -> impl Iterator<Item = &D> {
        self.denies.iter()
    }

    /// Every exclusion taken hold of again by `rehold`.
    pub(crate) fn rehold_with(&mut self, rehold: impl Fn(&mut D)) {
        rehold_each(&mut self.denies, rehold);
    }
}

/// Every exclusion in `denies` taken hold of again by `rehold`, then re-sorted.
pub(crate) fn rehold_each<D: Ord>(denies: &mut BTreeSet<D>, rehold: impl Fn(&mut D)) {
    *denies = std::mem::take(denies)
        .into_iter()
        .map(|mut deny| {
            rehold(&mut deny);
            deny
        })
        .collect();
}

impl<A: Allows, D: Denies<A>> Table<A, D> {
    pub(crate) fn supports(&self, s: A::Subject<'_>) -> bool {
        self.allows.iter().any(|a| a.contains(s))
    }

    pub(crate) fn excludes(&self, s: A::Subject<'_>) -> bool {
        self.denies.iter().any(|d| d.matches(s).is_some())
    }

    /// Computed, never stored: a table cannot hold a subject's evidence apart
    /// from its keys.
    pub(crate) fn evidence(&self, s: A::Subject<'_>) -> Evidence {
        Evidence {
            positive: self.supports(s),
            negative: self.excludes(s),
        }
    }

    /// Permitted at its own subject; descendants may still be excluded.
    pub(crate) fn live(&self) -> impl Iterator<Item = &A> {
        (self.allows.iter()).filter(move |a| self.evidence(a.own()).permits())
    }

    /// Cite the least matching exclusion by match kind, then stable key order.
    pub(crate) fn withheld(&self, s: A::Subject<'_>) -> Option<Withheld<D>> {
        let witness = (self.denies.iter())
            .filter_map(|d| Some((d.matches(s)?, d)))
            .min_by_key(|&(matched_by, _)| matched_by);
        match witness {
            Some((matched_by, scope)) => Some(Withheld::Excluded {
                scope: Box::new(scope.clone()),
                matched_by,
            }),
            None => (!self.supports(s)).then_some(Withheld::MissingAllowance),
        }
    }

    /// [`withheld`](Self::withheld) as a judgment: `Ok` exactly when `s` has
    /// positive evidence alone.
    ///
    /// # Errors
    /// What withholds `s`.
    pub(crate) fn admits(&self, s: A::Subject<'_>) -> Result<(), Withheld<D>> {
        self.withheld(s).map_or(Ok(()), Err)
    }
}

/// `∧`, pointwise on evidence: denies join; an allow survives where both
/// tables support its own subject.
impl<A: Allows, D: Denies<A>> Meet for Table<A, D> {
    fn meet(self, other: Self) -> Self {
        let allows = (self.allows.iter().chain(&other.allows))
            .filter(|a| self.supports(a.own()) && other.supports(a.own()))
            .cloned()
            .collect();
        let denies = self.denies.into_iter().chain(other.denies).collect();
        Self { allows, denies }
    }
}

/// `⊕`, pointwise on evidence: the baseline and support join through it.
impl<A: Allows, D: Denies<A>> Join for Table<A, D> {
    fn join(mut self, other: Self) -> Self {
        self.allows.extend(other.allows);
        let all = self.allows.clone();
        self.allows.retain(|a| !all.iter().any(|b| b.absorbs(a)));
        self.denies.extend(other.denies);
        self
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{Allows, Denies, Table};
    use crate::authority::policy::exec::tests::Rng;
    use crate::authority::policy::exec::{ExecAllow, tests};
    use crate::authority::policy::fs::{FsAllow, FsRules};
    use crate::authority::policy::{Extent, GrantPath, Join, Meet};
    use crate::authority::policy::{Flag, Privilege, ShellVerb, lattice::Privileges};
    use crate::path::{Excluded, GrantSpelling, RealPath, Subject, Trace};
    use crate::test_helper::{real, trace};
    use std::path::{Path, PathBuf};

    /// The three obligations of [`Allows`], at every subject given.
    fn obligations<'s, A: Allows + 's>(allows: &[A], subjects: &[A::Subject<'s>]) {
        for a in allows {
            assert!(a.contains(a.own()), "{a:?} does not hold its own subject");
            for k in allows {
                let shared = subjects.iter().any(|&s| a.contains(s) && k.contains(s));
                assert!(
                    !shared || a.contains(k.own()) || k.contains(a.own()),
                    "{a:?} and {k:?} share a subject and do not nest"
                );
                if a.contains(k.own()) {
                    for &s in subjects {
                        assert!(
                            !k.contains(s) || a.contains(s),
                            "{a:?} holds {k:?}'s own subject, and {k:?} a subject {a:?} does not"
                        );
                    }
                }
            }
        }
    }

    /// `ev(a ∧ b, s) = ev(a, s) ∧ ev(b, s)` and likewise for `⊕`, Both and
    /// Neither included, at every subject; and on what the meet makes, a
    /// semilattice, structurally: `a ∧ a = a`, commutative, associative; and
    /// likewise `⊕`, with `top` the meet's unit and the empty table the join's.
    /// The tables' allowances meet the three obligations that make the first
    /// exact.
    fn laws<'s, A: Allows + 's, D: Denies<A>>(
        mut rng: Rng,
        top: &Table<A, D>,
        random: impl Fn(&mut Rng) -> Table<A, D>,
        subjects: &[A::Subject<'s>],
    ) {
        for _ in 0..100 {
            let (a, b, c) = (random(&mut rng), random(&mut rng), random(&mut rng));
            obligations(&a.allows().cloned().collect::<Vec<_>>(), subjects);
            let (met, joined) = (a.clone().meet(b.clone()), a.clone().join(b.clone()));
            let said = format!("a = {a:?}\nb = {b:?}\nc = {c:?}");
            for &s in subjects {
                let (x, y) = (a.evidence(s), b.evidence(s));
                assert_eq!(met.evidence(s), x.meet(y), "∧\n{said}");
                assert_eq!(joined.evidence(s), x.join(y), "⊕\n{said}");
            }
            assert_eq!(a.clone().meet(a.clone()), a, "{said}");
            assert_eq!(a.clone().join(a.clone()), a, "{said}");
            assert_eq!(met, b.clone().meet(a.clone()), "{said}");
            assert_eq!(joined, b.clone().join(a.clone()), "{said}");
            let (right_met, right_joined) = (b.clone().meet(c.clone()), b.join(c.clone()));
            assert_eq!(met.meet(c.clone()), a.clone().meet(right_met), "{said}");
            assert_eq!(joined.join(c), a.clone().join(right_joined), "{said}");
            assert_eq!(top.clone().meet(a.clone()), a, "{said}");
            assert_eq!(a.clone().join(Table::default()), a, "{said}");
        }
    }

    #[test]
    fn the_privilege_meet_and_join_are_pointwise_on_evidence() {
        let env = |name: &str| Privilege::Env(Some(name.into()));
        let detach = Privilege::Verb(Flag::Shell(ShellVerb::Detach));
        let all = [
            Privilege::Net,
            Privilege::Gpu,
            detach,
            Privilege::Env(None),
            env("A"),
            env("B"),
        ];
        let subjects: Vec<_> = all.iter().collect();
        let top = Table::new(all[..4].iter().cloned(), []);
        let random = |rng: &mut Rng| {
            let mut draw = || -> Vec<_> {
                let drawn = all.iter().filter(|_| rng.below(3) == 0);
                drawn.cloned().collect()
            };
            // Joined to nothing, as a resolved table is.
            let table: Privileges = Table::new(draw(), draw());
            table.join(Table::default())
        };
        laws(Rng(0x2545_f491_4f6c_dd1d), &top, random, &subjects);
    }

    #[test]
    fn the_exec_meet_and_join_are_pointwise_on_evidence() {
        let paths = tests::paths();
        let subjects: Vec<_> = tests::subjects(&paths).collect();
        let top = Table::new([ExecAllow::Any], []);
        laws(
            Rng(0x9e37_79b9_7f4a_7c15),
            &top,
            |rng| tests::random(rng).0,
            &subjects,
        );
    }

    /// A tempdir tree with a symlink to a directory, a hard link and a renamed
    /// directory, and the real path of its root.
    fn tree() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = real(tmp.path()).as_path().to_path_buf();
        for dir in ["d/secrets", "e/sub", "old/inner"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("d/secrets/f"), "").unwrap();
        std::fs::hard_link(root.join("d/secrets/f"), root.join("d/hard")).unwrap();
        std::fs::rename(root.join("old"), root.join("moved")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("e"), root.join("link")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(root.join("e"), root.join("link")).unwrap();
        (tmp, root)
    }

    /// The tree's names as the allowance and the exclusion each makes: its
    /// root, a case pair of which one is absent, the link, the hard link, the
    /// renamed directory.
    fn prefixes(root: &Path) -> Vec<(GrantPath<Extent>, GrantPath<Excluded>)> {
        let names = [
            "d",
            "d/Secrets",
            "d/secrets",
            "d/secrets/f",
            "d/hard",
            "link",
            "e",
            "e/sub",
            "moved",
        ];
        std::iter::once(root.to_path_buf())
            .chain(names.map(|name| root.join(name)))
            .map(|path| GrantSpelling::new(crate::path::utf8(&path).unwrap()))
            .map(|path| {
                (
                    GrantPath::<Trace>::walk(path.clone()).unwrap(),
                    GrantPath::<Excluded>::walk(path).unwrap(),
                )
            })
            .collect()
    }

    /// Places beneath the tree's names, and one beside it.
    fn places(root: &Path) -> Vec<RealPath> {
        ["d", "d/secrets/f", "e/sub", "moved/inner", "z"]
            .map(|name| trace(root.join(name)).real().clone())
            .into()
    }

    /// A table over the tree's names, each present one time in three: as an
    /// allowance, an exclusion or both; the places; and everywhere.
    fn random_region(
        rng: &mut Rng,
        prefixes: &[(GrantPath<Extent>, GrantPath<Excluded>)],
        places: &[RealPath],
    ) -> FsRules {
        let (mut allows, mut denies) = (Vec::new(), Vec::new());
        for (allow, deny) in prefixes {
            let said = rng.below(9);
            if matches!(said, 0 | 1) {
                allows.push(FsAllow::Prefix(allow.clone()));
            }
            if matches!(said, 1 | 2) {
                denies.push(deny.clone());
            }
        }
        for place in places {
            if rng.below(3) == 0 {
                allows.push(FsAllow::RunPlace(place.clone()));
            }
        }
        if rng.below(6) == 0 {
            allows.push(FsAllow::Prefix(GrantPath::everywhere()));
        }
        FsRules::new(allows, denies)
    }

    #[test]
    fn the_fs_meet_and_join_are_pointwise_on_evidence() {
        let (_tmp, root) = tree();
        let accesses: Vec<Trace> = [
            "d/secrets/f/x",
            "d/Secrets/x",
            "d/SECRETS/y",
            "d/hard",
            "d/x",
            "link/x",
            "e/x",
            "e/sub/x",
            "moved/inner",
            "z",
            "z/y",
        ]
        .map(|name| trace(root.join(name)))
        .into();
        let subjects: Vec<Subject<'_>> = (accesses.iter())
            .flat_map(|t| [Subject::Access(t), Subject::Position(t.real())])
            .chain([Subject::Everywhere])
            .collect();
        let top = Table::new([FsAllow::Prefix(GrantPath::everywhere())], []);
        let (prefixes, places) = (prefixes(&root), places(&root));
        let random = |rng: &mut Rng| random_region(rng, &prefixes, &places);
        laws(Rng(0x5851_f42d_4c95_7f2d), &top, random, &subjects);
    }
}
