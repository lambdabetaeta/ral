//! The unifier's trailed state: one ranked union-find arena per sort, the
//! grade watch table, the region depth, and the undo trail that rolls a
//! failed unification back.

use super::{AnyId, CompId, GradeId, RowId, TyId, Unifier, WeakSource};
use crate::source::Span;
use crate::syntax::Name;
use std::convert::Infallible;
use std::hash::Hash;
use std::num::NonZeroU32;

/// Polymorphism level of a unifier class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Rank {
    Weak(WeakSource),
    Region(NonZeroU32),
    Generic,
}

impl Rank {
    /// Greatest lower bound in `Weak < Region(1) < ... < Generic`; keeps
    /// `self`'s `WeakSource` when both sides are weak.
    pub(super) fn meet(&self, other: &Self) -> Self {
        match (self, other) {
            // Or-patterns test left-to-right, so `self` wins when both are `Weak`.
            (Self::Weak(src), _) | (_, Self::Weak(src)) => Self::Weak(src.clone()),
            (Self::Region(a), Self::Region(b)) => Self::Region((*a).min(*b)),
            (Self::Region(r), Self::Generic) | (Self::Generic, Self::Region(r)) => Self::Region(*r),
            (Self::Generic, Self::Generic) => Self::Generic,
        }
    }

    /// Whether lowering toward `target` changes `self` (to `target`).
    pub(super) fn needs_lower(&self, target: &Self) -> bool {
        match (self, target) {
            (Self::Region(_), Self::Weak(_)) => true,
            (Self::Region(cur), Self::Region(r)) => *cur > *r,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(super) struct Root<D> {
    pub(super) rank: Rank,
    /// While free, what narrowed its kind or made it deep; once fixed, what fixed it.
    pub(super) witness: Option<Span>,
    /// An arrow's parameter, as a function names it.
    pub(super) param: Option<Name>,
    pub(super) desc: D,
}

#[derive(Clone)]
pub(super) enum Slot<I: Sort> {
    Link(I),
    /// A class's representative, with the class's size for union by size.
    Root {
        size: u32,
        root: Root<I::Desc>,
    },
}

/// An id of one sort, naming a slot of that sort's arena.
pub(super) trait Sort: Copy + Eq + Hash + Into<AnyId> + 'static {
    type Desc: Clone;
    fn at(ix: u32) -> Self;
    fn ix(self) -> usize;
    fn arena(u: &Unifier) -> &Vec<Slot<Self>>;
    fn arena_mut(u: &mut Unifier) -> &mut Vec<Slot<Self>>;
    fn undo(self, prev: Slot<Self>) -> Undo;
}

macro_rules! impl_sort {
    ($id:ident, $desc:ty, $arena:ident, $variant:ident) => {
        impl Sort for $id {
            type Desc = $desc;
            fn at(ix: u32) -> Self {
                Self(ix)
            }
            fn ix(self) -> usize {
                self.0 as usize
            }
            fn arena(u: &Unifier) -> &Vec<Slot<Self>> {
                &u.$arena
            }
            fn arena_mut(u: &mut Unifier) -> &mut Vec<Slot<Self>> {
                &mut u.$arena
            }
            fn undo(self, prev: Slot<Self>) -> Undo {
                Undo::$variant(self, prev)
            }
        }

        impl From<$id> for AnyId {
            fn from(id: $id) -> Self {
                Self::$variant(id)
            }
        }
    };
}

pub(super) use impl_sort;

#[derive(Clone)]
pub(super) enum Undo {
    Ty(TyId, Slot<TyId>),
    Comp(CompId, Slot<CompId>),
    Row(RowId, Slot<RowId>),
    Grade(GradeId, Slot<GradeId>),
    WatchPush(TyId),
    WatchRemove(TyId, Vec<GradeId>),
}

/// Puts back `old` at `id`, unless `id` was allocated after the checkpoint
/// `len`, which truncation removes.
fn restore<I: Sort>(arena: &mut [Slot<I>], len: usize, id: I, old: Slot<I>) {
    if id.ix() < len {
        arena[id.ix()] = old;
    }
}

impl Unifier {
    pub(crate) fn enter(&mut self) {
        self.rank = self.rank.checked_add(1).expect("region depth overflow");
    }

    pub(crate) fn exit(&mut self) {
        // `TOP` is the least `NonZeroU32`, so exiting it fails.
        self.rank = NonZeroU32::new(self.rank.get() - 1).expect("no region to exit");
    }

    #[cfg(test)]
    pub(crate) fn in_region<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.enter();
        let out = f(self);
        self.exit();
        out
    }

    pub(crate) fn rank(&self) -> NonZeroU32 {
        self.rank
    }

    // --- Arena & undo trail primitives ---

    pub(super) fn alloc_raw<I: Sort>(
        &mut self,
        rank: Rank,
        witness: Option<Span>,
        desc: I::Desc,
    ) -> I {
        self.alloc_root(Root {
            rank,
            witness,
            param: None,
            desc,
        })
    }

    pub(super) fn alloc_root<I: Sort>(&mut self, root: Root<I::Desc>) -> I {
        let arena = I::arena_mut(self);
        let id = I::at(u32::try_from(arena.len()).expect("unifier arena exhausted"));
        arena.push(Slot::Root { size: 1, root });
        id
    }

    pub(super) fn alloc<I: Sort>(&mut self, desc: I::Desc) -> I {
        self.alloc_raw(Rank::Region(self.rank), None, desc)
    }

    /// Completes a placeholder allocated before recursing into a cyclic graph.
    pub(super) fn fill<I: Sort>(&mut self, id: I, desc: I::Desc) {
        match &mut I::arena_mut(self)[id.ix()] {
            Slot::Root { root, .. } => root.desc = desc,
            Slot::Link(_) => unreachable!("placeholder linked before it was filled"),
        }
    }

    /// Names the parameter of `arrow`, allocated and not yet linked.
    pub(super) fn name_param(&mut self, arrow: CompId, name: Option<Name>) {
        match &mut self.comps[arrow.ix()] {
            Slot::Root { root, .. } => root.param = name,
            Slot::Link(_) => unreachable!("an arrow linked before it was named"),
        }
    }

    pub(super) fn root<I: Sort>(&self, mut id: I) -> I {
        while let Slot::Link(parent) = I::arena(self)[id.ix()] {
            id = parent;
        }
        id
    }

    /// `root`'s class size and description.
    pub(super) fn class<I: Sort>(&self, root: I) -> (u32, &Root<I::Desc>) {
        match &I::arena(self)[root.ix()] {
            Slot::Root { size, root } => (*size, root),
            Slot::Link(_) => unreachable!("expected canonical root slot"),
        }
    }

    pub(super) fn root_slot<I: Sort>(&self, root: I) -> &Root<I::Desc> {
        self.class(root).1
    }

    /// The description of `id`'s class.
    pub(super) fn desc<I: Sort>(&self, id: I) -> &I::Desc {
        &self.root_slot(self.root(id)).desc
    }

    pub(super) fn set_slot<I: Sort>(&mut self, id: I, next: Slot<I>) {
        let prev = std::mem::replace(&mut I::arena_mut(self)[id.ix()], next);
        if self.tx_depth > 0 {
            self.trail.push(id.undo(prev));
        }
    }

    /// Rewrites root `r`'s description or bookkeeping, keeping its class.
    pub(super) fn update<I: Sort>(&mut self, r: I, f: impl FnOnce(&mut Root<I::Desc>)) {
        let (size, root) = self.class(r);
        let mut root = root.clone();
        f(&mut root);
        self.set_slot(r, Slot::Root { size, root });
    }

    pub(super) fn find<I: Sort>(&mut self, id: I) -> I {
        let root = self.root(id);
        let mut cur = id;
        while let Slot::Link(parent) = I::arena(self)[cur.ix()] {
            if parent != root {
                self.set_slot(cur, Slot::Link(root));
            }
            cur = parent;
        }
        root
    }

    /// Links the smaller of two classes under the larger, ties linking `a`
    /// under `b`, and makes `merged` the class's root, which it returns.
    pub(super) fn union<I: Sort>(&mut self, a: I, b: I, merged: Root<I::Desc>) -> I {
        let (size_a, size_b) = (self.class(a).0, self.class(b).0);
        let (child, parent) = if size_a > size_b { (b, a) } else { (a, b) };
        self.set_slot(child, Slot::Link(parent));
        self.set_slot(
            parent,
            Slot::Root {
                size: size_a + size_b,
                root: merged,
            },
        );
        parent
    }

    /// Unites two classes keeping `kept`'s description.
    pub(super) fn merge_roots<I: Sort>(&mut self, other: I, kept: I) {
        let (a, b) = (self.root_slot(other), self.root_slot(kept));
        let merged = Root {
            rank: b.rank.meet(&a.rank),
            witness: b.witness.or(a.witness),
            param: b.param.clone().or_else(|| a.param.clone()),
            desc: b.desc.clone(),
        };
        self.union(other, kept, merged);
    }

    /// Gives free class `free` `structure`'s description, witnessed by the
    /// span in force. They stay two classes, so each variable keeps what fixed
    /// it; whatever is unified with either next meets the same children.
    pub(super) fn bind<I: Sort>(&mut self, free: I, structure: I) {
        let (from, to) = (self.root_slot(free), self.root_slot(structure));
        let rank = from.rank.meet(&to.rank);
        let bound = Root {
            rank: rank.clone(),
            witness: self.at,
            param: to.param.clone(),
            desc: to.desc.clone(),
        };
        let size = self.class(free).0;
        self.set_slot(free, Slot::Root { size, root: bound });
        self.lower(structure, &rank);
    }

    pub(crate) fn transactional<T, E>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let lens = (
            self.tys.len(),
            self.comps.len(),
            self.rows.len(),
            self.grades.len(),
        );
        let trail_len = self.trail.len();
        self.tx_depth += 1;
        let result = f(self);
        if result.is_err() {
            while self.trail.len() > trail_len {
                match self.trail.pop().expect("trail above checkpoint") {
                    Undo::Ty(id, old) => restore(&mut self.tys, lens.0, id, old),
                    Undo::Comp(id, old) => restore(&mut self.comps, lens.1, id, old),
                    Undo::Row(id, old) => restore(&mut self.rows, lens.2, id, old),
                    Undo::Grade(id, old) => restore(&mut self.grades, lens.3, id, old),
                    Undo::WatchPush(ty_root) => {
                        if let Some(list) = self.grade_watchers.get_mut(&ty_root) {
                            list.pop();
                            if list.is_empty() {
                                self.grade_watchers.remove(&ty_root);
                            }
                        }
                    }
                    Undo::WatchRemove(ty_root, old) => {
                        if ty_root.ix() < lens.0 {
                            self.grade_watchers.insert(ty_root, old);
                        }
                    }
                }
            }
            self.tys.truncate(lens.0);
            self.comps.truncate(lens.1);
            self.rows.truncate(lens.2);
            self.grades.truncate(lens.3);
        }
        self.tx_depth -= 1;
        if self.tx_depth == 0 {
            self.trail.clear();
        }
        result
    }

    pub(crate) fn probe<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let Err(out) = self.transactional(|u| Err::<Infallible, T>(f(u)));
        out
    }

    pub(super) fn push_watch(&mut self, ty_root: TyId, grade: GradeId) {
        self.grade_watchers.entry(ty_root).or_default().push(grade);
        if self.tx_depth > 0 {
            self.trail.push(Undo::WatchPush(ty_root));
        }
    }

    pub(super) fn take_watches(&mut self, ty_root: TyId) -> Vec<GradeId> {
        let Some(list) = self.grade_watchers.remove(&ty_root) else {
            return Vec::new();
        };
        if self.tx_depth > 0 {
            self.trail.push(Undo::WatchRemove(ty_root, list.clone()));
        }
        list
    }

    /// How many slots the arenas hold, of every sort.
    #[cfg(test)]
    pub(super) fn slots(&self) -> usize {
        self.tys.len() + self.comps.len() + self.rows.len() + self.grades.len()
    }
}
