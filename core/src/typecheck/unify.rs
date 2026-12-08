//! First-order graph union-find unifier over value types, computation types,
//! rows, and grades (Pottier & Rémy Ch. 10 / Huet 1976).
//!
//! Each sort's terms live as nodes in that sort's union-find arena, so an id
//! names a class of its own sort only.  Classes unite by size under a
//! path-compressing `find` (amortised O(α(n)); the non-compressing `root` is
//! O(log n)).  Compound constructors unite before recursing (Hopcroft–Karp /
//! Huet), so equi-recursive cycles — including differently anchored streams —
//! terminate without pair tables: each union removes a class.  Every bind and
//! constructor merge also walks the structure involved (cycle, depth and kind
//! checks), so a unification is linear in the graph per step, not near-linear
//! overall.  Cycles must cross data (`List`, `Map`, `Record`, `Variant`); row
//! spines stay finite.  Mutations during `unify_*` are trailed and rolled back
//! atomically on error.

use super::error::{CycleVia, TypeErrorKind, UnifyError, UnifyResult};
use crate::source::Span;
// Row and curried arrow tails count as width against the ceiling, not depth.
use crate::ty::MAX_UNIFY_DEPTH;
use crate::ty::{Head, Kind, Label, on_graph_stack};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::ops::ControlFlow;
use std::sync::Arc;

mod graph;

/// Unit-scoped weak nodes (`0`), finite region depths (`1..`), and generalized
/// (quantified) nodes (`GENERIC`).
pub(crate) const WEAK: u32 = 0;
pub(crate) const TOP: u32 = 1;
pub(crate) const GENERIC: u32 = u32::MAX;

/// What made a variable weak, so a mismatch on it can say which use shares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeakSource {
    /// The result of a boundary, named as the program spells it.
    Boundary { name: Arc<str>, span: Option<Span> },
    /// A host binding without a scheme.
    Host(Arc<str>),
    /// A residual an earlier unit stored, whose own source is gone.
    Residual,
}

impl WeakSource {
    #[cfg(test)]
    pub(crate) fn boundary(name: impl Into<Arc<str>>) -> Self {
        Self::Boundary {
            name: name.into(),
            span: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct TyId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct CompId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct RowId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct GradeId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SchemeId(TyId);

/// A class of any sort.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AnyId {
    Ty(TyId),
    Comp(CompId),
    Row(RowId),
    Grade(GradeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompHead {
    Fun(TyId, CompId),
    Return(GradeHead, TyId),
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GradeHead {
    Value,
    Output,
    Free(GradeId),
}

#[derive(Clone)]
struct Root<D> {
    /// Weakness is `rank == WEAK`.
    rank: u32,
    /// Why a weak node is weak, for messages only.
    provenance: Option<WeakSource>,
    /// While free, what narrowed its kind or made it deep; once fixed, what fixed it.
    witness: Option<Span>,
    desc: D,
}

#[derive(Clone)]
enum Slot<I: Sort> {
    Link(I),
    /// A class's representative, with the class's size for union by size.
    Root {
        size: u32,
        root: Root<I::Desc>,
    },
}

#[derive(Clone, Copy)]
enum ValDesc {
    Free { kind: Kind },
    Unit,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List(TyId),
    Map(TyId),
    Handle(GradeId, TyId),
    Record(RowId),
    Variant(RowId),
    Thunk(CompId),
}

#[derive(Clone, Copy)]
enum CompDesc {
    Free,
    Return(GradeId, TyId),
    Fun(TyId, CompId),
}

#[derive(Clone)]
enum RowDesc {
    Free { deep: bool },
    Empty,
    Extend(Label, TyId, RowId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GradeDesc {
    Free,
    Value,
    Output,
}

impl ValDesc {
    const fn head(self) -> Option<Head> {
        Some(match self {
            Self::Unit => Head::Unit,
            Self::Bool => Head::Bool,
            Self::Int => Head::Int,
            Self::Float => Head::Float,
            Self::String => Head::String,
            Self::Bytes => Head::Bytes,
            Self::List(_) => Head::List,
            Self::Map(_) => Head::Map,
            Self::Record(_) => Head::Record,
            Self::Variant(_) => Head::Variant,
            Self::Thunk(_) => Head::Thunk,
            Self::Handle(..) => Head::Handle,
            Self::Free { .. } => return None,
        })
    }

    /// A free type whose kind was narrowed, which carries a witness.
    fn narrowed(&self) -> bool {
        matches!(self, Self::Free { kind } if *kind != Kind::Any)
    }
}

impl RowDesc {
    /// A deep free row, which carries a witness.
    const fn narrowed(&self) -> bool {
        matches!(self, Self::Free { deep: true })
    }
}

/// An id of one sort, naming a slot of that sort's arena.
trait Sort: Copy + Eq + Hash + Into<AnyId> + 'static {
    type Desc: Clone;
    fn at(ix: u32) -> Self;
    fn ix(self) -> usize;
    fn arena(u: &Unifier) -> &Vec<Slot<Self>>;
    fn arena_mut(u: &mut Unifier) -> &mut Vec<Slot<Self>>;
    fn undo(self, prev: Slot<Self>) -> Undo;
}

macro_rules! sort {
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

sort!(TyId, ValDesc, tys, Ty);
sort!(CompId, CompDesc, comps, Comp);
sort!(RowId, RowDesc, rows, Row);
sort!(GradeId, GradeDesc, grades, Grade);

#[derive(Clone)]
enum Undo {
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

#[cfg_attr(test, derive(Clone))]
pub(crate) struct Unifier {
    rank: u32,
    tys: Vec<Slot<TyId>>,
    comps: Vec<Slot<CompId>>,
    rows: Vec<Slot<RowId>>,
    grades: Vec<Slot<GradeId>>,
    trail: Vec<Undo>,
    tx_depth: u32,
    /// Free grades waiting on a free payload, keyed on its root: if that
    /// payload excludes `Unit`, each watching grade must be `Value`.
    grade_watchers: HashMap<TyId, Vec<GradeId>>,
    /// The span in force: the witness of any kind narrowed or variable bound.
    pub(crate) at: Option<Span>,
}

impl Default for Unifier {
    fn default() -> Self {
        Self::new()
    }
}

/// An instantiation's copies of generic classes, and the producers among
/// them, whose grades are registered once every copy is filled.
#[derive(Default)]
struct Copies {
    tys: HashMap<TyId, TyId>,
    comps: HashMap<CompId, CompId>,
    rows: HashMap<RowId, RowId>,
    grades: HashMap<GradeId, GradeId>,
    producers: Vec<(GradeId, TyId)>,
}

impl Unifier {
    pub(crate) fn new() -> Self {
        Self {
            rank: TOP,
            tys: Vec::new(),
            comps: Vec::new(),
            rows: Vec::new(),
            grades: Vec::new(),
            trail: Vec::new(),
            tx_depth: 0,
            grade_watchers: HashMap::new(),
            at: None,
        }
    }

    pub(crate) fn enter(&mut self) {
        self.rank += 1;
    }

    pub(crate) fn exit(&mut self) {
        assert!(self.rank > TOP, "no region to exit");
        self.rank -= 1;
    }

    #[cfg(test)]
    pub(crate) fn in_region<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.enter();
        let out = f(self);
        self.exit();
        out
    }

    pub(crate) fn rank(&self) -> u32 {
        self.rank
    }

    // --- Arena & undo trail primitives ---

    fn alloc_raw<I: Sort>(
        &mut self,
        rank: u32,
        provenance: Option<WeakSource>,
        witness: Option<Span>,
        desc: I::Desc,
    ) -> I {
        let arena = I::arena_mut(self);
        let id = I::at(u32::try_from(arena.len()).expect("unifier arena exhausted"));
        arena.push(Slot::Root {
            size: 1,
            root: Root {
                rank,
                provenance,
                witness,
                desc,
            },
        });
        id
    }

    fn alloc<I: Sort>(&mut self, desc: I::Desc) -> I {
        self.alloc_raw(self.rank, None, None, desc)
    }

    /// Completes a placeholder allocated before recursing into a cyclic graph.
    fn fill<I: Sort>(&mut self, id: I, desc: I::Desc) {
        match &mut I::arena_mut(self)[id.ix()] {
            Slot::Root { root, .. } => root.desc = desc,
            Slot::Link(_) => unreachable!("placeholder linked before it was filled"),
        }
    }

    fn root<I: Sort>(&self, mut id: I) -> I {
        while let Slot::Link(parent) = I::arena(self)[id.ix()] {
            id = parent;
        }
        id
    }

    /// `root`'s class size and description.
    fn class<I: Sort>(&self, root: I) -> (u32, &Root<I::Desc>) {
        match &I::arena(self)[root.ix()] {
            Slot::Root { size, root } => (*size, root),
            Slot::Link(_) => unreachable!("expected canonical root slot"),
        }
    }

    fn root_slot<I: Sort>(&self, root: I) -> &Root<I::Desc> {
        self.class(root).1
    }

    /// The description of `id`'s class.
    fn desc<I: Sort>(&self, id: I) -> &I::Desc {
        &self.root_slot(self.root(id)).desc
    }

    fn set_slot<I: Sort>(&mut self, id: I, next: Slot<I>) {
        let prev = std::mem::replace(&mut I::arena_mut(self)[id.ix()], next);
        if self.tx_depth > 0 {
            self.trail.push(id.undo(prev));
        }
    }

    /// Rewrites root `r`'s description or bookkeeping, keeping its class.
    fn update<I: Sort>(&mut self, r: I, f: impl FnOnce(&mut Root<I::Desc>)) {
        let (size, root) = self.class(r);
        let mut root = root.clone();
        f(&mut root);
        self.set_slot(r, Slot::Root { size, root });
    }

    fn find<I: Sort>(&mut self, id: I) -> I {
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
    fn union<I: Sort>(&mut self, a: I, b: I, merged: Root<I::Desc>) -> I {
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

    fn transactional<T, E>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, E>) -> Result<T, E> {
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

    fn push_watch(&mut self, ty_root: TyId, grade: GradeId) {
        self.grade_watchers.entry(ty_root).or_default().push(grade);
        if self.tx_depth > 0 {
            self.trail.push(Undo::WatchPush(ty_root));
        }
    }

    fn take_watches(&mut self, ty_root: TyId) -> Vec<GradeId> {
        let Some(list) = self.grade_watchers.remove(&ty_root) else {
            return Vec::new();
        };
        if self.tx_depth > 0 {
            self.trail.push(Undo::WatchRemove(ty_root, list.clone()));
        }
        list
    }

    // --- Constructors ---

    pub(crate) fn unit(&mut self) -> TyId {
        self.alloc(ValDesc::Unit)
    }

    pub(crate) fn bool(&mut self) -> TyId {
        self.alloc(ValDesc::Bool)
    }

    pub(crate) fn int(&mut self) -> TyId {
        self.alloc(ValDesc::Int)
    }

    pub(crate) fn float(&mut self) -> TyId {
        self.alloc(ValDesc::Float)
    }

    pub(crate) fn string(&mut self) -> TyId {
        self.alloc(ValDesc::String)
    }

    pub(crate) fn bytes(&mut self) -> TyId {
        self.alloc(ValDesc::Bytes)
    }

    pub(crate) fn list(&mut self, elem: TyId) -> TyId {
        self.alloc(ValDesc::List(elem))
    }

    pub(crate) fn map(&mut self, elem: TyId) -> TyId {
        self.alloc(ValDesc::Map(elem))
    }

    pub(crate) fn handle(&mut self, grade: GradeId, payload: TyId) -> TyId {
        self.register_producer(grade, payload);
        self.alloc(ValDesc::Handle(grade, payload))
    }

    pub(crate) fn record(&mut self, row: RowId) -> TyId {
        self.alloc(ValDesc::Record(row))
    }

    pub(crate) fn variant(&mut self, row: RowId) -> TyId {
        self.alloc(ValDesc::Variant(row))
    }

    pub(crate) fn thunk(&mut self, comp: CompId) -> TyId {
        self.alloc(ValDesc::Thunk(comp))
    }

    pub(crate) fn empty_row(&mut self) -> RowId {
        self.alloc(RowDesc::Empty)
    }

    pub(crate) fn extend_row(&mut self, label: Label, ty: TyId, rest: RowId) -> RowId {
        self.alloc(RowDesc::Extend(label, ty, rest))
    }

    pub(crate) fn value_grade(&mut self) -> GradeId {
        self.alloc(GradeDesc::Value)
    }

    pub(crate) fn output_grade(&mut self) -> GradeId {
        self.alloc(GradeDesc::Output)
    }

    pub(crate) fn bind_grade_value(&mut self, grade: GradeId) {
        let r = self.find(grade);
        if self.root_slot(r).desc == GradeDesc::Free {
            self.update(r, |root| root.desc = GradeDesc::Value);
        }
    }

    pub(crate) fn ret(&mut self, grade: GradeId, ty: TyId) -> CompId {
        self.register_producer(grade, ty);
        self.alloc(CompDesc::Return(grade, ty))
    }

    pub(crate) fn pure(&mut self, ty: TyId) -> CompId {
        let g = self.value_grade();
        self.ret(g, ty)
    }

    pub(crate) fn command(&mut self) -> CompId {
        let g = self.output_grade();
        let u = self.unit();
        self.ret(g, u)
    }

    pub(crate) fn fun(&mut self, param: TyId, body: CompId) -> CompId {
        self.alloc(CompDesc::Fun(param, body))
    }

    pub(crate) fn arrows(
        &mut self,
        params: impl IntoIterator<Item = TyId, IntoIter: DoubleEndedIterator>,
        tail: CompId,
    ) -> CompId {
        params
            .into_iter()
            .rev()
            .fold(tail, |body, param| self.fun(param, body))
    }

    pub(crate) fn fresh_ty(&mut self) -> TyId {
        self.fresh_kinded(Kind::Any)
    }

    pub(crate) fn fresh_kinded(&mut self, kind: Kind) -> TyId {
        let desc = ValDesc::Free { kind };
        let witness = if desc.narrowed() { self.at } else { None };
        self.alloc_raw(self.rank, None, witness, desc)
    }

    pub(crate) fn fresh_comp(&mut self) -> CompId {
        self.alloc(CompDesc::Free)
    }

    pub(crate) fn fresh_row(&mut self) -> RowId {
        self.fresh_deep_row(false)
    }

    pub(crate) fn fresh_deep_row(&mut self, deep: bool) -> RowId {
        let desc = RowDesc::Free { deep };
        let witness = if desc.narrowed() { self.at } else { None };
        self.alloc_raw(self.rank, None, witness, desc)
    }

    pub(crate) fn fresh_grade(&mut self) -> GradeId {
        self.alloc(GradeDesc::Free)
    }

    // --- Inspection ---

    fn inspect_grade(&self, id: GradeId) -> GradeHead {
        let r = self.root(id);
        match self.root_slot(r).desc {
            GradeDesc::Value => GradeHead::Value,
            GradeDesc::Output => GradeHead::Output,
            GradeDesc::Free => GradeHead::Free(r),
        }
    }

    pub(crate) fn inspect_comp(&self, id: CompId) -> CompHead {
        match *self.desc(id) {
            CompDesc::Fun(param, body) => CompHead::Fun(param, body),
            CompDesc::Return(grade, ty) => CompHead::Return(self.inspect_grade(grade), ty),
            CompDesc::Free => CompHead::Free,
        }
    }

    pub(crate) fn inspect_ty_head(&self, id: TyId) -> Option<Head> {
        self.desc(id).head()
    }

    pub(crate) fn inspect_thunk(&self, id: TyId) -> Option<CompId> {
        match *self.desc(id) {
            ValDesc::Thunk(c) => Some(c),
            _ => None,
        }
    }

    fn clash<I: Into<AnyId>, const N: usize>(
        &self,
        kind: TypeErrorKind,
        nodes: [I; N],
    ) -> Box<UnifyError> {
        Box::new(UnifyError {
            kind,
            weak: self.weak_source_in(nodes),
            committed_at: None,
        })
    }

    fn comp_clash(&self, kind: TypeErrorKind, [ra, rb]: [CompId; 2]) -> Box<UnifyError> {
        Box::new(UnifyError {
            kind,
            weak: self.weak_source_in([ra, rb]),
            committed_at: self.committed_span(ra).or_else(|| self.committed_span(rb)),
        })
    }

    fn committed_span(&self, root: CompId) -> Option<Span> {
        match self.root_slot(root).desc {
            CompDesc::Return(g, _) if self.inspect_grade(g) == GradeHead::Value => {
                self.root_slot(root).witness
            }
            _ => None,
        }
    }

    pub(crate) fn variant_payload_under_lists(&self, mut id: TyId, tag: &str) -> Option<TyId> {
        let mut seen = HashSet::new();
        loop {
            let r = self.root(id);
            if !seen.insert(r) {
                return None;
            }
            match self.root_slot(r).desc {
                ValDesc::List(elem) => id = elem,
                ValDesc::Variant(row) => {
                    let mut cur = row;
                    while let RowDesc::Extend(label, payload, rest) = self.desc(cur) {
                        if matches!(label, Label::Case(name) if name == tag) {
                            return Some(*payload);
                        }
                        cur = *rest;
                    }
                    return None;
                }
                ValDesc::Free { .. }
                | ValDesc::Unit
                | ValDesc::Bool
                | ValDesc::Int
                | ValDesc::Float
                | ValDesc::String
                | ValDesc::Bytes
                | ValDesc::Map(_)
                | ValDesc::Handle(..)
                | ValDesc::Record(_)
                | ValDesc::Thunk(_) => return None,
            }
        }
    }

    // --- Producer grade improvement ---

    fn excludes_unit(&self, ty: TyId) -> bool {
        match *self.desc(ty) {
            ValDesc::Free { kind } => !kind.admits(Head::Unit),
            desc => desc.head() != Some(Head::Unit),
        }
    }

    fn register_producer(&mut self, grade: GradeId, payload: TyId) {
        let gr = self.find(grade);
        if self.root_slot(gr).desc != GradeDesc::Free {
            return;
        }
        let g_rank = self.root_slot(gr).rank;
        if self.excludes_unit(payload) {
            if g_rank != GENERIC {
                self.bind_grade_value(gr);
            }
            return;
        }
        let pr = self.find(payload);
        let p_rank = self.root_slot(pr).rank;
        if g_rank == GENERIC || p_rank == GENERIC {
            return;
        }
        if matches!(self.root_slot(pr).desc, ValDesc::Free { .. }) {
            // The grade retains its payload, not the other way round.
            self.lower(pr, g_rank, None);
            self.push_watch(pr, gr);
        }
    }

    fn fire_grade_watches(&mut self, ty_root: TyId) -> UnifyResult {
        for grade in self.take_watches(ty_root) {
            let gr = self.find(grade);
            match self.root_slot(gr).desc {
                GradeDesc::Free => self.bind_grade_value(gr),
                GradeDesc::Value => {}
                GradeDesc::Output => {
                    let unit = self.unit();
                    return Err(self.clash(
                        TypeErrorKind::TyMismatch {
                            types: self.show_tys([unit, ty_root]),
                        },
                        [unit, ty_root],
                    ));
                }
            }
        }
        Ok(())
    }

    // --- Reachability: rank lowering, provenance, generalisation ---

    fn canonical(&self, id: AnyId) -> AnyId {
        match id {
            AnyId::Ty(t) => self.root(t).into(),
            AnyId::Comp(c) => self.root(c).into(),
            AnyId::Row(r) => self.root(r).into(),
            AnyId::Grade(g) => self.root(g).into(),
        }
    }

    /// Root `r`'s children, left to right.
    fn children(&self, r: AnyId) -> impl DoubleEndedIterator<Item = AnyId> + use<> {
        let pair: [Option<AnyId>; 2] = match r {
            AnyId::Ty(t) => match self.root_slot(t).desc {
                ValDesc::List(a) | ValDesc::Map(a) => [Some(a.into()), None],
                ValDesc::Handle(g, a) => [Some(g.into()), Some(a.into())],
                ValDesc::Record(row) | ValDesc::Variant(row) => [Some(row.into()), None],
                ValDesc::Thunk(c) => [Some(c.into()), None],
                ValDesc::Free { .. }
                | ValDesc::Unit
                | ValDesc::Bool
                | ValDesc::Int
                | ValDesc::Float
                | ValDesc::String
                | ValDesc::Bytes => [None, None],
            },
            AnyId::Comp(c) => match self.root_slot(c).desc {
                CompDesc::Return(g, a) => [Some(g.into()), Some(a.into())],
                CompDesc::Fun(a, b) => [Some(a.into()), Some(b.into())],
                CompDesc::Free => [None, None],
            },
            AnyId::Row(row) => match &self.root_slot(row).desc {
                RowDesc::Extend(_, a, rest) => [Some((*a).into()), Some((*rest).into())],
                RowDesc::Free { .. } | RowDesc::Empty => [None, None],
            },
            AnyId::Grade(_) => [None, None],
        };
        pair.into_iter().flatten()
    }

    /// Root `r`'s rank and provenance, whatever its sort.
    fn tag(&self, r: AnyId) -> (u32, Option<&WeakSource>) {
        fn of<D>(root: &Root<D>) -> (u32, Option<&WeakSource>) {
            (root.rank, root.provenance.as_ref())
        }
        match r {
            AnyId::Ty(t) => of(self.root_slot(t)),
            AnyId::Comp(c) => of(self.root_slot(c)),
            AnyId::Row(row) => of(self.root_slot(row)),
            AnyId::Grade(g) => of(self.root_slot(g)),
        }
    }

    /// Rewrites root `r`'s rank and provenance, whatever its sort.
    fn retag(&mut self, r: AnyId, f: impl FnOnce(&mut u32, &mut Option<WeakSource>)) {
        match r {
            AnyId::Ty(t) => self.update(t, |root| f(&mut root.rank, &mut root.provenance)),
            AnyId::Comp(c) => self.update(c, |root| f(&mut root.rank, &mut root.provenance)),
            AnyId::Row(row) => self.update(row, |root| f(&mut root.rank, &mut root.provenance)),
            AnyId::Grade(g) => self.update(g, |root| f(&mut root.rank, &mut root.provenance)),
        }
    }

    /// Roots reachable from `start` through roots satisfying `enter`, depth
    /// first and left to right; a root failing `enter` is neither listed nor
    /// walked through.
    fn reach(&self, start: AnyId, enter: impl Fn(AnyId) -> bool) -> Vec<AnyId> {
        let mut stack = vec![start];
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        while let Some(id) = stack.pop() {
            let r = self.canonical(id);
            if !seen.insert(r) {
                continue;
            }
            if enter(r) {
                out.push(r);
                stack.extend(self.children(r).rev());
            }
        }
        out
    }

    fn lower(&mut self, start: impl Into<AnyId>, target_rank: u32, source: Option<&WeakSource>) {
        let sources = |provenance: Option<&WeakSource>| source.is_some() && provenance.is_none();
        let roots = self.reach(start.into(), |r| {
            let (rank, provenance) = self.tag(r);
            rank != GENERIC && (rank > target_rank || sources(provenance))
        });
        for r in roots {
            let sourced = sources(self.tag(r).1);
            self.retag(r, |rank, provenance| {
                *rank = (*rank).min(target_rank);
                if sourced {
                    *provenance = source.cloned();
                }
            });
        }
    }

    pub(crate) fn mark_weak(&mut self, ty: TyId, source: &WeakSource) {
        self.lower(ty, WEAK, Some(source));
    }

    /// The first provenance reachable from any of `nodes`.
    fn weak_source_in(
        &self,
        nodes: impl IntoIterator<Item = impl Into<AnyId>>,
    ) -> Option<WeakSource> {
        nodes.into_iter().find_map(|node| {
            self.reach(node.into(), |_| true)
                .into_iter()
                .find_map(|r| self.tag(r).1.cloned())
        })
    }

    /// The source of the first weak free node in `scheme`.
    pub(crate) fn undecided_source_in_scheme(&self, scheme: SchemeId) -> Option<WeakSource> {
        // Grades are always quantified, so never undecided.
        let free = |r: AnyId| match r {
            AnyId::Ty(t) => matches!(self.root_slot(t).desc, ValDesc::Free { .. }),
            AnyId::Comp(c) => matches!(self.root_slot(c).desc, CompDesc::Free),
            AnyId::Row(row) => matches!(self.root_slot(row).desc, RowDesc::Free { .. }),
            AnyId::Grade(_) => false,
        };
        self.reach(scheme.0.into(), |_| true)
            .into_iter()
            .find(|&r| self.tag(r).0 == WEAK && free(r))
            .map(|r| {
                self.tag(r)
                    .1
                    .cloned()
                    .expect("every weak node carries provenance")
            })
    }

    // --- Generalize & instantiate ---

    pub(crate) fn monomorphic(&self, ty: TyId) -> SchemeId {
        let r = self.root(ty);
        debug_assert!(
            self.root_slot(r).rank <= self.rank,
            "monomorphic scheme cannot wrap a deeper region's node"
        );
        SchemeId(r)
    }

    pub(crate) fn generalize(&mut self, root: TyId) -> SchemeId {
        let r = self.find(root);
        let rank = self.rank;
        for id in self.reach(r.into(), |id| self.tag(id).0 > rank) {
            self.retag(id, |rank, _| *rank = GENERIC);
        }
        SchemeId(r)
    }

    pub(crate) fn instantiate(&mut self, scheme: SchemeId) -> TyId {
        let mut copies = Copies::default();
        let out = self.inst_ty(scheme.0, &mut copies);
        for (g, a) in copies.producers {
            self.register_producer(g, a);
        }
        out
    }

    /// `id`'s copy, if made already or needing none (it is not generic);
    /// else a copy, recorded so cycles close on it, still describing its
    /// original's children, with the description to rewrite it by.
    fn copy<I: Sort>(
        &mut self,
        id: I,
        copies: &mut HashMap<I, I>,
        narrowed: fn(&I::Desc) -> bool,
    ) -> ControlFlow<I, (I, I::Desc)> {
        let r = self.find(id);
        if let Some(&copy) = copies.get(&r) {
            return ControlFlow::Break(copy);
        }
        let root = self.root_slot(r);
        if root.rank != GENERIC {
            return ControlFlow::Break(r);
        }
        let desc = root.desc.clone();
        let witness = if narrowed(&desc) { self.at } else { None };
        let copy = self.alloc_raw(self.rank, None, witness, desc.clone());
        copies.insert(r, copy);
        ControlFlow::Continue((copy, desc))
    }

    fn inst_ty(&mut self, id: TyId, copies: &mut Copies) -> TyId {
        on_graph_stack(|| {
            let (copy, desc) = match self.copy(id, &mut copies.tys, ValDesc::narrowed) {
                ControlFlow::Break(done) => return done,
                ControlFlow::Continue(fresh) => fresh,
            };
            let desc = match desc {
                ValDesc::Free { .. }
                | ValDesc::Unit
                | ValDesc::Bool
                | ValDesc::Int
                | ValDesc::Float
                | ValDesc::String
                | ValDesc::Bytes => return copy,
                ValDesc::List(a) => ValDesc::List(self.inst_ty(a, copies)),
                ValDesc::Map(a) => ValDesc::Map(self.inst_ty(a, copies)),
                ValDesc::Handle(g, a) => {
                    let (g, a) = self.inst_producer(g, a, copies);
                    ValDesc::Handle(g, a)
                }
                ValDesc::Record(row) => ValDesc::Record(self.inst_row(row, copies)),
                ValDesc::Variant(row) => ValDesc::Variant(self.inst_row(row, copies)),
                ValDesc::Thunk(c) => ValDesc::Thunk(self.inst_comp(c, copies)),
            };
            self.fill(copy, desc);
            copy
        })
    }

    fn inst_producer(
        &mut self,
        grade: GradeId,
        payload: TyId,
        copies: &mut Copies,
    ) -> (GradeId, TyId) {
        let grade = match self.copy(grade, &mut copies.grades, |_| false) {
            ControlFlow::Break(grade) | ControlFlow::Continue((grade, _)) => grade,
        };
        let payload = self.inst_ty(payload, copies);
        copies.producers.push((grade, payload));
        (grade, payload)
    }

    /// A curried arrow's tail is width, so the spine is a loop; each arrow
    /// is filled once its tail is copied.
    fn inst_comp(&mut self, id: CompId, copies: &mut Copies) -> CompId {
        let mut arrows = Vec::new();
        let mut at = id;
        let end = loop {
            let (copy, desc) = match self.copy(at, &mut copies.comps, |_| false) {
                ControlFlow::Break(done) => break done,
                ControlFlow::Continue(fresh) => fresh,
            };
            match desc {
                CompDesc::Free => break copy,
                CompDesc::Return(g, a) => {
                    let (g, a) = self.inst_producer(g, a, copies);
                    self.fill(copy, CompDesc::Return(g, a));
                    break copy;
                }
                CompDesc::Fun(domain, rest) => {
                    arrows.push((copy, self.inst_ty(domain, copies)));
                    at = rest;
                }
            }
        };
        let head = arrows.first().map_or(end, |&(copy, _)| copy);
        arrows.into_iter().rev().fold(end, |rest, (copy, domain)| {
            self.fill(copy, CompDesc::Fun(domain, rest));
            copy
        });
        head
    }

    /// A row's rest is width, so the spine is a loop; each extension is
    /// filled once its rest is copied.
    fn inst_row(&mut self, id: RowId, copies: &mut Copies) -> RowId {
        let mut links = Vec::new();
        let mut at = id;
        let end = loop {
            let (copy, desc) = match self.copy(at, &mut copies.rows, RowDesc::narrowed) {
                ControlFlow::Break(done) => break done,
                ControlFlow::Continue(fresh) => fresh,
            };
            match desc {
                RowDesc::Free { .. } | RowDesc::Empty => break copy,
                RowDesc::Extend(label, field, rest) => {
                    links.push((copy, label, self.inst_ty(field, copies)));
                    at = rest;
                }
            }
        };
        let head = links.first().map_or(end, |&(copy, ..)| copy);
        links
            .into_iter()
            .rev()
            .fold(end, |rest, (copy, label, field)| {
                self.fill(copy, RowDesc::Extend(label, field, rest));
                copy
            });
        head
    }

    // --- Unification ---

    pub(crate) fn unify_ty(&mut self, a: TyId, b: TyId) -> UnifyResult {
        self.transactional(|u| u.unify_ty_inner(a, b, 0))
    }

    pub(crate) fn unify_comp(&mut self, a: CompId, b: CompId) -> UnifyResult {
        self.transactional(|u| u.unify_comp_inner(a, b, 0))
    }

    pub(crate) fn unify_row(&mut self, a: RowId, b: RowId) -> UnifyResult {
        self.transactional(|u| u.unify_row_inner(a, b, 0))
    }

    /// Unites two classes keeping `kept`'s description.
    fn merge_roots<I: Sort>(&mut self, other: I, kept: I) {
        let (a, b) = (self.root_slot(other), self.root_slot(kept));
        let merged = Root {
            rank: a.rank.min(b.rank),
            provenance: b.provenance.clone().or_else(|| a.provenance.clone()),
            witness: b.witness.or(a.witness),
            desc: b.desc.clone(),
        };
        self.union(other, kept, merged);
    }

    /// Links free class `free` into `structure`'s, which keeps its
    /// description and gains the span in force as its witness.
    fn bind<I: Sort>(&mut self, free: I, structure: I) -> I {
        let (free_slot, struct_slot) = (self.root_slot(free), self.root_slot(structure));
        let rank = free_slot.rank.min(struct_slot.rank);
        let provenance = (free_slot.provenance.clone()).or_else(|| struct_slot.provenance.clone());
        let merged = Root {
            witness: struct_slot.witness.or(self.at),
            ..struct_slot.clone()
        };
        let root = self.union(free, structure, merged);
        self.lower(root, rank, provenance.as_ref());
        root
    }

    fn unify_ty_inner(&mut self, a: TyId, b: TyId, depth: u32) -> UnifyResult {
        on_graph_stack(|| self.unify_ty_step(a, b, depth))
    }

    fn unify_ty_step(&mut self, a: TyId, b: TyId, depth: u32) -> UnifyResult {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return Ok(());
        }
        match (self.root_slot(ra).desc, self.root_slot(rb).desc) {
            (ValDesc::Free { kind: ka }, ValDesc::Free { kind: kb }) => {
                let (sa, sb) = (self.root_slot(ra), self.root_slot(rb));
                let (kind, witness) = meet_kind((ka, sa.witness), (kb, sb.witness));
                let merged = Root {
                    rank: sa.rank.min(sb.rank),
                    provenance: sa.provenance.clone().or_else(|| sb.provenance.clone()),
                    witness,
                    desc: ValDesc::Free { kind },
                };
                let root = self.union(rb, ra, merged);
                let gone = if root == ra { rb } else { ra };
                for g in self.take_watches(gone) {
                    self.push_watch(root, g);
                }
                if !kind.admits(Head::Unit) {
                    self.fire_grade_watches(root)?;
                }
                Ok(())
            }
            (ValDesc::Free { .. }, _) => self.bind_ty(ra, rb, depth),
            (_, ValDesc::Free { .. }) => self.bind_ty(rb, ra, depth),
            (desc_a, desc_b) => {
                let depth = deeper(depth)?;
                match (desc_a, desc_b) {
                    (ValDesc::Unit, ValDesc::Unit)
                    | (ValDesc::Bool, ValDesc::Bool)
                    | (ValDesc::Int, ValDesc::Int)
                    | (ValDesc::Float, ValDesc::Float)
                    | (ValDesc::String, ValDesc::String)
                    | (ValDesc::Bytes, ValDesc::Bytes) => {
                        self.merge_roots(rb, ra);
                        Ok(())
                    }
                    (ValDesc::List(a1), ValDesc::List(b1))
                    | (ValDesc::Map(a1), ValDesc::Map(b1)) => {
                        self.merge_roots(rb, ra);
                        self.unify_ty_inner(a1, b1, depth)
                    }
                    (ValDesc::Handle(ga, ta), ValDesc::Handle(gb, tb)) => {
                        self.unify_producers([ra, rb], (ga, ta), (gb, tb), depth, |u| {
                            u.clash(
                                TypeErrorKind::TyMismatch {
                                    types: u.show_tys([ra, rb]),
                                },
                                [ra, rb],
                            )
                        })
                    }
                    (ValDesc::Record(r1), ValDesc::Record(r2))
                    | (ValDesc::Variant(r1), ValDesc::Variant(r2)) => {
                        self.merge_roots(rb, ra);
                        self.unify_row_inner(r1, r2, depth)
                    }
                    (ValDesc::Thunk(c1), ValDesc::Thunk(c2)) => {
                        self.refuse_data_free_merge(ra.into(), rb.into())?;
                        self.merge_roots(rb, ra);
                        self.unify_comp_inner(c1, c2, depth)
                    }
                    // Different heads; free classes were bound above.
                    _ => Err(self.clash(
                        TypeErrorKind::TyMismatch {
                            types: self.show_tys([ra, rb]),
                        },
                        [ra, rb],
                    )),
                }
            }
        }
    }

    fn bind_ty(&mut self, free: TyId, structure: TyId, depth: u32) -> UnifyResult {
        self.refuse_data_free_cycle(free.into(), structure.into())?;
        self.check_depth(structure.into(), depth)?;
        self.admit(free, structure)?;
        let root = self.bind(free, structure);
        if self.excludes_unit(root) {
            self.fire_grade_watches(free)?;
        } else {
            let _ = self.take_watches(free);
        }
        Ok(())
    }

    fn unify_comp_inner(&mut self, a: CompId, b: CompId, depth: u32) -> UnifyResult {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return Ok(());
        }
        match (self.root_slot(ra).desc, self.root_slot(rb).desc) {
            (CompDesc::Free, CompDesc::Free) => {
                self.merge_roots(rb, ra);
                Ok(())
            }
            (CompDesc::Free, _) => self.bind_comp(ra, rb, depth),
            (_, CompDesc::Free) => self.bind_comp(rb, ra, depth),
            (CompDesc::Return(ga, ta), CompDesc::Return(gb, tb)) => {
                let depth = deeper(depth)?;
                self.unify_producers([ra, rb], (ga, ta), (gb, tb), depth, |u| {
                    u.comp_clash(
                        TypeErrorKind::CompTyMismatch {
                            types: u.show_comps([ra, rb]),
                        },
                        [ra, rb],
                    )
                })
            }
            (CompDesc::Fun(a1, b1), CompDesc::Fun(a2, b2)) => {
                let param_depth = deeper(depth)?;
                self.refuse_data_free_merge(ra.into(), rb.into())?;
                self.merge_roots(rb, ra);
                self.unify_ty_inner(a1, a2, param_depth)?;
                // Curried arrow tails are width, matching `dag_height`.
                self.unify_comp_inner(b1, b2, depth)
            }
            (CompDesc::Return(..), CompDesc::Fun(..))
            | (CompDesc::Fun(..), CompDesc::Return(..)) => {
                let _ = deeper(depth)?;
                Err(self.comp_clash(
                    TypeErrorKind::CompTyMismatch {
                        types: self.show_comps([ra, rb]),
                    },
                    [ra, rb],
                ))
            }
        }
    }

    fn bind_comp(&mut self, free: CompId, structure: CompId, depth: u32) -> UnifyResult {
        self.refuse_data_free_cycle(free.into(), structure.into())?;
        self.check_depth(structure.into(), depth)?;
        self.bind(free, structure);
        Ok(())
    }

    /// Two `Handle`s or two `Return`s, roots `ra` and `rb`, as one producer.
    /// A payload too deep, cyclic or of the wrong kind says so; any other
    /// clash is `mismatch`, which shows the pair as it stood before.
    fn unify_producers<I: Sort>(
        &mut self,
        [ra, rb]: [I; 2],
        (ga, ta): (GradeId, TyId),
        (gb, tb): (GradeId, TyId),
        depth: u32,
        mismatch: impl FnOnce(&Self) -> Box<UnifyError>,
    ) -> UnifyResult {
        self.transactional(|u| {
            if u.producers_clash((ga, ta), (gb, tb)) {
                return Err(None);
            }
            u.refuse_data_free_merge(ra.into(), rb.into())
                .map_err(Some)?;
            u.merge_roots(rb, ra);
            u.unify_ty_inner(ta, tb, depth).map_err(Some)?;
            if u.producers_clash((ga, ta), (gb, tb)) {
                return Err(None);
            }
            u.unify_grade(ga, gb);
            Ok(())
        })
        .map_err(|err: Option<Box<UnifyError>>| match err {
            Some(inner)
                if matches!(
                    inner.kind,
                    TypeErrorKind::TypeTooDeep
                        | TypeErrorKind::CyclicType { .. }
                        | TypeErrorKind::KindMismatch { .. }
                ) =>
            {
                inner
            }
            Some(inner) => {
                let mut outer = mismatch(self);
                outer.weak = inner.weak;
                outer
            }
            None => mismatch(self),
        })
    }

    fn producers_clash(&self, (ga, ta): (GradeId, TyId), (gb, tb): (GradeId, TyId)) -> bool {
        let (ga, gb) = (self.inspect_grade(ga), self.inspect_grade(gb));
        let output_without_unit =
            |grade, ty| matches!(grade, GradeHead::Output) && self.excludes_unit(ty);
        matches!(
            (ga, gb),
            (GradeHead::Value, GradeHead::Output) | (GradeHead::Output, GradeHead::Value)
        ) || output_without_unit(ga, tb)
            || output_without_unit(gb, ta)
    }

    fn unify_grade(&mut self, a: GradeId, b: GradeId) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        match (self.root_slot(ra).desc, self.root_slot(rb).desc) {
            (GradeDesc::Free, _)
            | (GradeDesc::Value, GradeDesc::Value)
            | (GradeDesc::Output, GradeDesc::Output) => self.merge_roots(ra, rb),
            (GradeDesc::Value | GradeDesc::Output, GradeDesc::Free) => self.merge_roots(rb, ra),
            (GradeDesc::Value, GradeDesc::Output) | (GradeDesc::Output, GradeDesc::Value) => {
                unreachable!("clashing grades in unify_grade")
            }
        }
    }

    // --- Validation: cycles, depth, kind & deep-data admission ---

    /// Merging two non-data constructors closes a data-free cycle, once their
    /// children are unified, iff either reaches the other through non-data
    /// edges. Checking both keeps the verdict independent of which survives.
    fn refuse_data_free_merge(&self, a: AnyId, b: AnyId) -> UnifyResult {
        self.refuse_data_free_cycle(a, b)?;
        self.refuse_data_free_cycle(b, a)
    }

    fn refuse_data_free_cycle(&self, anchor: AnyId, from: AnyId) -> UnifyResult {
        let mut seen = HashSet::new();
        let mut pending = vec![(from, false, false)];
        while let Some((id, crossed_arg, crossed_wrapper)) = pending.pop() {
            let r = self.canonical(id);
            if r == anchor {
                let via = match (crossed_arg, crossed_wrapper) {
                    (false, _) => CycleVia::Returns,
                    (true, false) => CycleVia::Applied,
                    (true, true) => CycleVia::Argument,
                };
                return Err(self.clash(TypeErrorKind::CyclicType { via }, [anchor, from]));
            }
            if !seen.insert((r, crossed_arg, crossed_wrapper)) {
                continue;
            }
            match r {
                AnyId::Ty(t) => match self.root_slot(t).desc {
                    ValDesc::Thunk(c) => pending.push((c.into(), crossed_arg, crossed_wrapper)),
                    ValDesc::Handle(_, a) => pending.push((a.into(), crossed_arg, true)),
                    // Data guards a cycle; leaves end one.
                    ValDesc::Free { .. }
                    | ValDesc::Unit
                    | ValDesc::Bool
                    | ValDesc::Int
                    | ValDesc::Float
                    | ValDesc::String
                    | ValDesc::Bytes
                    | ValDesc::List(_)
                    | ValDesc::Map(_)
                    | ValDesc::Record(_)
                    | ValDesc::Variant(_) => {}
                },
                AnyId::Comp(c) => match self.root_slot(c).desc {
                    CompDesc::Return(_, a) => pending.push((a.into(), crossed_arg, true)),
                    CompDesc::Fun(arg, res) => {
                        pending.push((res.into(), crossed_arg, true));
                        pending.push((arg.into(), true, crossed_wrapper || crossed_arg));
                    }
                    CompDesc::Free => {}
                },
                // Neither is pushed: only data leads to a row, and a grade
                // is a leaf.
                AnyId::Row(_) | AnyId::Grade(_) => {}
            }
        }
        Ok(())
    }

    fn check_depth(&self, root: AnyId, depth: u32) -> UnifyResult {
        let mut state = HeightState {
            limit: MAX_UNIFY_DEPTH.saturating_sub(depth),
            active: HashSet::new(),
            memo: HashMap::new(),
        };
        let _ = self.dag_height(root, 0, &mut state).ok_or_else(too_deep)?;
        Ok(())
    }

    fn dag_height(&self, id: AnyId, cur_depth: u32, state: &mut HeightState) -> Option<u32> {
        let r = self.canonical(id);
        if state.active.contains(&r) {
            return Some(0);
        }
        if let Some(&h) = state.memo.get(&r) {
            return (cur_depth.saturating_add(h) <= state.limit).then_some(h);
        }
        let h = on_graph_stack(|| match r {
            AnyId::Ty(t) => match self.root_slot(t).desc {
                ValDesc::List(a) | ValDesc::Map(a) | ValDesc::Handle(_, a) => {
                    self.unary_height(r, a.into(), cur_depth, state)
                }
                ValDesc::Record(row) | ValDesc::Variant(row) => {
                    self.unary_height(r, row.into(), cur_depth, state)
                }
                ValDesc::Thunk(c) => self.unary_height(r, c.into(), cur_depth, state),
                ValDesc::Free { .. }
                | ValDesc::Unit
                | ValDesc::Bool
                | ValDesc::Int
                | ValDesc::Float
                | ValDesc::String
                | ValDesc::Bytes => Some(0),
            },
            AnyId::Comp(c) => match self.root_slot(c).desc {
                CompDesc::Free => Some(0),
                CompDesc::Return(_, a) => self.unary_height(r, a.into(), cur_depth, state),
                CompDesc::Fun(..) => self.arrows_height(c, cur_depth, state),
            },
            // A row's spine is walked iteratively: its rest counts as width.
            AnyId::Row(row) => {
                let mut max_h = 0u32;
                let mut cur = row;
                while let RowDesc::Extend(_, ty, rest) = &self.root_slot(cur).desc {
                    if cur != row
                        && let Some(&h) = state.memo.get(&cur.into())
                    {
                        if cur_depth.saturating_add(h) > state.limit {
                            return None;
                        }
                        max_h = max_h.max(h);
                        break;
                    }
                    if cur_depth >= state.limit {
                        return None;
                    }
                    let sub = self.dag_height((*ty).into(), cur_depth + 1, state)?;
                    max_h = max_h.max(1_u32.saturating_add(sub));
                    cur = self.root(*rest);
                }
                Some(max_h)
            }
            AnyId::Grade(_) => Some(0),
        })?;
        // A depth guard: back-edges count 0, so a memoised height under a cycle only under-counts.
        state.memo.insert(r, h);
        Some(h)
    }

    /// A curried arrow's spine, walked iteratively: its tail counts as width.
    fn arrows_height(&self, fun: CompId, cur_depth: u32, state: &mut HeightState) -> Option<u32> {
        let mut max_h = 0u32;
        let mut cur = fun;
        let mut spine = Vec::new();
        while state.active.insert(cur.into()) {
            if cur != fun
                && let Some(&h) = state.memo.get(&cur.into())
            {
                state.active.remove(&cur.into());
                if cur_depth.saturating_add(h) > state.limit {
                    return None;
                }
                max_h = max_h.max(h);
                break;
            }
            spine.push(cur);
            let payload = match self.root_slot(cur).desc {
                CompDesc::Fun(arg, _) | CompDesc::Return(_, arg) => arg,
                CompDesc::Free => break,
            };
            if cur_depth >= state.limit {
                return None;
            }
            let sub = self.dag_height(payload.into(), cur_depth + 1, state)?;
            max_h = max_h.max(1_u32.saturating_add(sub));
            match self.root_slot(cur).desc {
                CompDesc::Fun(_, res) => cur = self.root(res),
                CompDesc::Return(..) | CompDesc::Free => break,
            }
        }
        for s in spine {
            state.active.remove(&s.into());
        }
        Some(max_h)
    }

    fn unary_height(
        &self,
        root: AnyId,
        child: AnyId,
        cur_depth: u32,
        state: &mut HeightState,
    ) -> Option<u32> {
        if cur_depth >= state.limit {
            return None;
        }
        state.active.insert(root);
        let sub = self.dag_height(child, cur_depth + 1, state)?;
        state.active.remove(&root);
        Some(1_u32.saturating_add(sub))
    }

    fn admit(&mut self, free_root: TyId, val_root: TyId) -> UnifyResult {
        let slot = self.root_slot(free_root);
        let (ValDesc::Free { kind }, witness) = (slot.desc, slot.witness) else {
            return Ok(());
        };
        if (self.root_slot(val_root).desc.head()).is_some_and(|head| !kind.admits(head)) {
            return Err(self.clash(
                TypeErrorKind::KindMismatch {
                    found: self.show_tys([val_root]),
                    kind,
                    witness,
                },
                [free_root, val_root],
            ));
        }
        if kind.is_deep() {
            let mut walk = DataWalk {
                source: free_root.into(),
                witness,
                seen: HashSet::from([free_root.into()]),
                owed_tys: Vec::new(),
                owed_rows: Vec::new(),
            };
            self.data_ty(val_root, &mut walk)?;
            self.impose_data(walk.owed_tys, walk.owed_rows, witness);
        }
        Ok(())
    }

    fn admit_row(&mut self, row_root: RowId, val_root: RowId) -> UnifyResult {
        let slot = self.root_slot(row_root);
        let (RowDesc::Free { deep: true }, witness) = (&slot.desc, slot.witness) else {
            return Ok(());
        };
        let mut walk = DataWalk {
            source: row_root.into(),
            witness,
            seen: HashSet::new(),
            owed_tys: Vec::new(),
            owed_rows: Vec::new(),
        };
        self.data_row(val_root, &mut walk)?;
        self.impose_data(walk.owed_tys, walk.owed_rows, witness);
        Ok(())
    }

    fn data_ty(&self, id: TyId, walk: &mut DataWalk) -> UnifyResult {
        on_graph_stack(|| self.data_ty_step(id, walk))
    }

    fn data_ty_step(&self, id: TyId, walk: &mut DataWalk) -> UnifyResult {
        let r = self.root(id);
        if !walk.seen.insert(r.into()) {
            return Ok(());
        }
        match self.root_slot(r).desc {
            ValDesc::Free { .. } => {
                walk.owed_tys.push(r);
                Ok(())
            }
            ValDesc::Unit
            | ValDesc::Bool
            | ValDesc::Int
            | ValDesc::Float
            | ValDesc::String
            | ValDesc::Bytes => Ok(()),
            ValDesc::List(a) | ValDesc::Map(a) => self.data_ty(a, walk),
            ValDesc::Record(row) | ValDesc::Variant(row) => self.data_row(row, walk),
            ValDesc::Thunk(_) | ValDesc::Handle(..) => Err(self.clash(
                TypeErrorKind::KindMismatch {
                    found: self.show_tys([r]),
                    kind: Kind::Data,
                    witness: walk.witness,
                },
                [walk.source, r.into()],
            )),
        }
    }

    fn data_row(&self, id: RowId, walk: &mut DataWalk) -> UnifyResult {
        let mut cur = self.root(id);
        loop {
            if !walk.seen.insert(cur.into()) {
                return Ok(());
            }
            match &self.root_slot(cur).desc {
                RowDesc::Empty => return Ok(()),
                RowDesc::Free { .. } => {
                    walk.owed_rows.push(cur);
                    return Ok(());
                }
                RowDesc::Extend(_, ty, rest) => {
                    self.data_ty(*ty, walk)?;
                    cur = self.root(*rest);
                }
            }
        }
    }

    fn impose_data(&mut self, owed_tys: Vec<TyId>, owed_rows: Vec<RowId>, witness: Option<Span>) {
        for ty in owed_tys {
            let r = self.find(ty);
            let slot = self.root_slot(r);
            if let ValDesc::Free { kind: current } = slot.desc {
                let (kind, w) = meet_kind((current, slot.witness), (Kind::Data, witness));
                if kind != current {
                    self.update(r, |root| {
                        root.desc = ValDesc::Free { kind };
                        root.witness = w;
                    });
                }
            }
        }
        for row in owed_rows {
            let r = self.find(row);
            if matches!(self.root_slot(r).desc, RowDesc::Free { deep: false }) {
                self.update(r, |root| {
                    root.desc = RowDesc::Free { deep: true };
                    root.witness = witness;
                });
            }
        }
    }

    // --- Scoped-label row unification (Leijen, one pass) ---

    fn row_spine(&self, start: RowId) -> (Vec<(RowId, Label, TyId)>, Option<RowId>) {
        let mut links = Vec::new();
        let mut cur = self.root(start);
        loop {
            match &self.root_slot(cur).desc {
                RowDesc::Extend(label, ty, rest) => {
                    links.push((cur, label.clone(), *ty));
                    cur = self.root(*rest);
                }
                RowDesc::Free { .. } => return (links, Some(cur)),
                RowDesc::Empty => return (links, None),
            }
        }
    }

    fn unify_row_inner(&mut self, a: RowId, b: RowId, depth: u32) -> UnifyResult {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return Ok(());
        }
        let min_rank = self.root_slot(ra).rank.min(self.root_slot(rb).rank);
        let provenance = self
            .root_slot(ra)
            .provenance
            .clone()
            .or_else(|| self.root_slot(rb).provenance.clone());
        self.lower(ra, min_rank, provenance.as_ref());
        self.lower(rb, min_rank, provenance.as_ref());

        let (links_a, tail_a) = self.row_spine(ra);
        let (links_b, tail_b) = self.row_spine(rb);

        let mut labels = links_a.iter().chain(&links_b);
        if let Some((_, first_l, first_ty)) = labels.next()
            && let Some((_, other_l, other_ty)) = labels
                .find(|(_, l, _)| std::mem::discriminant(l) != std::mem::discriminant(first_l))
        {
            let lone = [(first_l, *first_ty), (other_l, *other_ty)]
                .map(|(label, ty)| self.lone(label.clone(), ty));
            return Err(self.clash(
                TypeErrorKind::TyMismatch {
                    types: self.show_tys(lone),
                },
                [ra, rb],
            ));
        }

        let (paired, left, right) = align(&links_a, &links_b);
        if tail_a.is_none()
            && let Some(&j) = right.first()
        {
            return Err(self.clash(
                TypeErrorKind::RowExtraField {
                    label: links_b[j].1.clone(),
                    known: links_a.iter().map(|(_, l, _)| l.to_string()).collect(),
                },
                [ra, rb],
            ));
        }
        if tail_b.is_none()
            && let Some(&i) = left.first()
        {
            return Err(self.clash(
                TypeErrorKind::RowMissingField {
                    label: links_a[i].1.to_string(),
                },
                [ra, rb],
            ));
        }
        if tail_a.is_some() && tail_a == tail_b && !(left.is_empty() && right.is_empty()) {
            return Err(self.clash(TypeErrorKind::RecursiveRow, [ra, rb]));
        }

        if tail_a.is_some() || tail_b.is_some() {
            let rest = match (tail_a, tail_b) {
                (Some(_), Some(v)) if left.is_empty() => v,
                (Some(v), Some(_)) if right.is_empty() => v,
                (Some(_), Some(_)) => self.fresh_row(),
                _ => self.empty_row(),
            };
            if let Some(v) = tail_a {
                let row = self.leftover(&links_b, tail_b, &right, rest);
                self.equate_tail(v, row, depth)?;
            }
            if let Some(v) = tail_b {
                let row = self.leftover(&links_a, tail_a, &left, rest);
                self.equate_tail(v, row, depth)?;
            }
        }
        for (i, j) in paired {
            self.unify_ty_inner(links_a[i].2, links_b[j].2, deeper(depth)?)?;
        }
        Ok(())
    }

    fn leftover(
        &mut self,
        links: &[(RowId, Label, TyId)],
        tail: Option<RowId>,
        picks: &[usize],
        rest: RowId,
    ) -> RowId {
        let start = links.len() - picks.len();
        let rest_root = self.root(rest);
        let rest_matches_tail = match tail {
            Some(t) => rest_root == t,
            None => matches!(self.root_slot(rest_root).desc, RowDesc::Empty),
        };
        if rest_matches_tail && picks.first().is_none_or(|&k| k == start) {
            return links.get(start).map_or(rest, |&(id, ..)| id);
        }
        picks.iter().rev().fold(rest, |acc, &k| {
            let (_, label, ty) = &links[k];
            self.extend_row(label.clone(), *ty, acc)
        })
    }

    /// The closed record or variant of `label` alone.
    fn lone(&mut self, label: Label, ty: TyId) -> TyId {
        let empty = self.empty_row();
        let variant = matches!(label, Label::Case(_));
        let row = self.extend_row(label, ty, empty);
        if variant {
            self.variant(row)
        } else {
            self.record(row)
        }
    }

    fn equate_tail(&mut self, tail: RowId, row: RowId, depth: u32) -> UnifyResult {
        let va = self.find(tail);
        let rb = self.find(row);
        if va == rb {
            return Ok(());
        }
        let (sa, sb) = (self.root_slot(va), self.root_slot(rb));
        if let (&RowDesc::Free { deep: deep_a }, &RowDesc::Free { deep: deep_b }) =
            (&sa.desc, &sb.desc)
        {
            let witness = match (deep_a, deep_b) {
                (true, true) => sb.witness.or(sa.witness),
                (true, false) => sa.witness,
                (false, true) => sb.witness,
                (false, false) => None,
            };
            let merged = Root {
                rank: sa.rank.min(sb.rank),
                provenance: sa.provenance.clone().or_else(|| sb.provenance.clone()),
                witness,
                desc: RowDesc::Free {
                    deep: deep_a || deep_b,
                },
            };
            self.union(va, rb, merged);
            return Ok(());
        }
        self.check_depth(rb.into(), depth)?;
        self.admit_row(va, rb)?;
        self.bind(va, rb);
        Ok(())
    }

    /// How many slots the arenas hold, of every sort.
    #[cfg(test)]
    fn slots(&self) -> usize {
        self.tys.len() + self.comps.len() + self.rows.len() + self.grades.len()
    }
}

fn too_deep() -> Box<UnifyError> {
    Box::new(UnifyError {
        kind: TypeErrorKind::TypeTooDeep,
        weak: None,
        committed_at: None,
    })
}

fn deeper(depth: u32) -> UnifyResult<u32> {
    if depth >= MAX_UNIFY_DEPTH {
        return Err(too_deep());
    }
    Ok(depth + 1)
}

fn meet_kind(
    (ka, wa): (Kind, Option<Span>),
    (kb, wb): (Kind, Option<Span>),
) -> (Kind, Option<Span>) {
    match ka.cmp(&kb) {
        std::cmp::Ordering::Less => (ka, wa),
        std::cmp::Ordering::Greater => (kb, wb),
        std::cmp::Ordering::Equal => (ka, wa.or(wb)),
    }
}

fn align(
    a: &[(RowId, Label, TyId)],
    b: &[(RowId, Label, TyId)],
) -> (Vec<(usize, usize)>, Vec<usize>, Vec<usize>) {
    let mut unclaimed: HashMap<&Label, VecDeque<usize>> = HashMap::new();
    for (j, (_, label, _)) in b.iter().enumerate() {
        unclaimed.entry(label).or_default().push_back(j);
    }
    let mut paired = Vec::new();
    let mut left = Vec::new();
    for (i, (_, label, _)) in a.iter().enumerate() {
        match unclaimed.get_mut(label).and_then(VecDeque::pop_front) {
            Some(j) => paired.push((i, j)),
            None => left.push(i),
        }
    }
    let mut right: Vec<usize> = unclaimed.into_values().flatten().collect();
    right.sort_unstable();
    (paired, left, right)
}

struct HeightState {
    limit: u32,
    active: HashSet<AnyId>,
    memo: HashMap<AnyId, u32>,
}

struct DataWalk {
    source: AnyId,
    witness: Option<Span>,
    seen: HashSet<AnyId>,
    owed_tys: Vec<TyId>,
    owed_rows: Vec<RowId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FileId;
    use crate::ty::{TyVar, UnitId, ValShape, Var};

    fn field(name: &str) -> Label {
        Label::Field(name.into())
    }

    fn case(name: &str) -> Label {
        Label::Case(name.into())
    }

    fn open_record_id(u: &mut Unifier, fields: &[(&str, TyId)], tail: RowId) -> TyId {
        let row = fields.iter().rev().fold(tail, |rest, (name, ty)| {
            u.extend_row(field(name), *ty, rest)
        });
        u.record(row)
    }

    fn closed_record_id(u: &mut Unifier, fields: &[(&str, TyId)]) -> TyId {
        let empty = u.empty_row();
        open_record_id(u, fields, empty)
    }

    #[test]
    fn equi_recursive_value_and_comp_anchored_streams_unify() {
        let mut u = Unifier::new();
        // Value-anchored: T = [head: Int, tail: U (F T)]
        let t = u.fresh_ty();
        let c_val = u.pure(t);
        let th_val = u.thunk(c_val);
        let int1 = u.int();
        let step_val = closed_record_id(&mut u, &[("head", int1), ("tail", th_val)]);
        u.unify_ty(t, step_val).unwrap();

        // Comp-anchored: C = F [head: Int, tail: U C]
        let c = u.fresh_comp();
        let th_comp = u.thunk(c);
        let int2 = u.int();
        let step_comp = closed_record_id(&mut u, &[("head", int2), ("tail", th_comp)]);
        let ret_comp = u.pure(step_comp);
        u.unify_comp(c, ret_comp).unwrap();

        // Both orientations terminate and agree.
        let mut u2 = u.clone();
        u.unify_ty(t, step_comp).unwrap();
        u2.unify_comp(c_val, c).unwrap();

        // Uneven unrolling: A = [A], B = [[B]].
        let a = u.fresh_ty();
        let la = u.list(a);
        u.unify_ty(a, la).unwrap();
        let b = u.fresh_ty();
        let lb = u.list(b);
        let llb = u.list(lb);
        u.unify_ty(b, llb).unwrap();
        u.unify_ty(a, b).unwrap();
    }

    #[test]
    fn data_free_cycles_are_refused_with_exact_via() {
        let mut u = Unifier::new();
        // Returns itself: c = Return(Value, Thunk(c))
        let c = u.fresh_comp();
        let th = u.thunk(c);
        let ret = u.pure(th);
        assert!(matches!(
            u.unify_comp(c, ret).map_err(|e| e.kind),
            Err(TypeErrorKind::CyclicType {
                via: CycleVia::Returns
            })
        ));
        assert_eq!(u.inspect_comp(c), CompHead::Free);

        // Applied to itself: f = Thunk(Fun(f, Return(Int)))
        let f = u.fresh_ty();
        let int = u.int();
        let body = u.pure(int);
        let fun = u.fun(f, body);
        let th_f = u.thunk(fun);
        assert!(matches!(
            u.unify_ty(f, th_f).map_err(|e| e.kind),
            Err(TypeErrorKind::CyclicType {
                via: CycleVia::Applied
            })
        ));
        assert_eq!(u.inspect_ty_head(f), None);

        // Takes a function of itself as argument: c2 = Fun(Thunk(Fun(Thunk(c2), r2)), r1)
        let c2 = u.fresh_comp();
        let r1 = u.fresh_comp();
        let r2 = u.fresh_comp();
        let th_c2 = u.thunk(c2);
        let inner = u.fun(th_c2, r2);
        let th_inner = u.thunk(inner);
        let outer = u.fun(th_inner, r1);
        assert!(matches!(
            u.unify_comp(c2, outer).map_err(|e| e.kind),
            Err(TypeErrorKind::CyclicType {
                via: CycleVia::Argument
            })
        ));
        assert_eq!(u.inspect_comp(c2), CompHead::Free);
    }

    #[test]
    fn failed_unification_rolls_back_arena_atomically() {
        let mut u = Unifier::new();
        u.enter();
        let x = u.fresh_ty();
        let g = u.fresh_grade();
        let ret = u.ret(g, x);
        let slots_before = u.slots();
        let watchers_before = u.grade_watchers.clone();

        // Field `a` binds `x = Int` (firing `g = Value`), then field `b` clashes `Int` vs `String`.
        let int = u.int();
        let string = u.string();
        let left = closed_record_id(&mut u, &[("a", x), ("b", x)]);
        let right = closed_record_id(&mut u, &[("a", int), ("b", string)]);
        let slots_setup = u.slots();
        let err = u.unify_ty(left, right).unwrap_err().kind;
        assert!(matches!(err, TypeErrorKind::TyMismatch { .. }));
        assert_eq!(
            err.render_message(),
            "couldn't match type Integer with type String"
        );
        assert_eq!(u.slots(), slots_setup);
        assert!(slots_setup > slots_before);
        assert_eq!(u.inspect_ty_head(x), None);
        assert_eq!(u.inspect_comp(ret), CompHead::Return(GradeHead::Free(g), x));
        assert_eq!(u.grade_watchers, watchers_before);

        // Failed Return unification over compound payloads keeps distinct expected/actual.
        let li = u.list(int);
        let ls = u.list(string);
        let c1 = u.pure(li);
        let c2 = u.pure(ls);
        let err = u.unify_comp(c1, c2).unwrap_err().kind;
        assert!(matches!(err, TypeErrorKind::CompTyMismatch { .. }));
        assert_eq!(
            err.render_message(),
            "couldn't match type [Integer] with type [String]"
        );
    }

    #[test]
    fn scoped_label_rows_handle_permutations_duplicates_mixed_and_recursive_fields() {
        let mut u = Unifier::new();
        // Permuted duplicates pair occurrence-by-occurrence: [x: a, y: Bool, x: b] ~ [x: Int, x: String, y: c]
        let (a, b, c) = (u.fresh_ty(), u.fresh_ty(), u.fresh_ty());
        let (int, string, boolean) = (u.int(), u.string(), u.bool());
        let r1 = closed_record_id(&mut u, &[("x", a), ("y", boolean), ("x", b)]);
        let r2 = closed_record_id(&mut u, &[("x", int), ("x", string), ("y", c)]);
        u.unify_ty(r1, r2).unwrap();
        assert_eq!(u.shown_ty(a), "Integer");
        assert_eq!(u.shown_ty(b), "String");
        assert_eq!(u.shown_ty(c), "Bool");

        // Mixed Field / Case labels refused.
        let empty1 = u.empty_row();
        let empty2 = u.empty_row();
        let f_row = u.extend_row(field("a"), int, empty1);
        let c_row = u.extend_row(case("a"), int, empty2);
        assert!(matches!(
            u.unify_row(f_row, c_row).map_err(|e| e.kind),
            Err(TypeErrorKind::TyMismatch { .. })
        ));

        // Shared tail with leftover refused as RecursiveRow.
        let rho = u.fresh_row();
        let ext = u.extend_row(field("a"), int, rho);
        assert!(matches!(
            u.unify_row(rho, ext).map_err(|e| e.kind),
            Err(TypeErrorKind::RecursiveRow)
        ));

        // Recursive record fields (payloads may recur; row spines stay finite).
        let r = u.fresh_ty();
        let x = u.fresh_ty();
        let y = u.fresh_ty();
        let (rho1, rho2) = (u.fresh_row(), u.fresh_row());
        let r_shape = open_record_id(&mut u, &[("a", x)], rho1);
        let x_shape = open_record_id(&mut u, &[("b", y)], rho2);
        u.unify_ty(r, r_shape).unwrap();
        u.unify_ty(x, x_shape).unwrap();
        u.unify_ty(r, x).unwrap();
        let bool_ty = u.bool();
        u.unify_ty(y, bool_ty).unwrap();
        let site = u.snapshot_site(r, UnitId::fresh());
        let ValShape::Record(fields) = &site[site.root()].shape else {
            panic!("expected record");
        };
        assert_eq!(fields.labels.len(), 2);
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "a" && *id == site.root())
        );
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "b" && site[*id].shape == ValShape::Bool)
        );
    }

    #[test]
    fn deep_data_admission_propagates_through_containers_and_rows_and_rolls_back_on_error() {
        let mut u = Unifier::new();
        let span = Span::new(FileId::DUMMY, 4, 9);
        u.at = Some(span);
        let d = u.fresh_kinded(Kind::Data);
        let elem = u.fresh_ty();
        let tail = u.fresh_row();
        let rec = open_record_id(&mut u, &[("elem", elem)], tail);
        u.unify_ty(d, rec).unwrap();

        // Imposed Kind::Data on `elem` and deep on `tail`, preserving `span`.
        let int = u.int();
        let c = u.pure(int);
        let thunk = u.thunk(c);
        let err = u.unify_ty(elem, thunk).unwrap_err().kind;
        assert!(matches!(
            err,
            TypeErrorKind::KindMismatch {
                kind: Kind::Data,
                witness,
                ..
            } if witness == Some(span)
        ));
        let empty = u.empty_row();
        let bad_tail = u.extend_row(field("f"), thunk, empty);
        let err = u.unify_row(tail, bad_tail).unwrap_err().kind;
        assert!(matches!(
            err,
            TypeErrorKind::KindMismatch {
                kind: Kind::Data,
                witness,
                ..
            } if witness == Some(span)
        ));
        // Rollback kept `elem` and `tail` intact.
        let ok_ty = u.string();
        u.unify_ty(elem, ok_ty).unwrap();
        let empty2 = u.empty_row();
        let ok_tail = u.extend_row(field("f"), ok_ty, empty2);
        u.unify_row(tail, ok_tail).unwrap();
    }

    #[test]
    fn generalize_instantiate_and_import_preserve_quantified_weak_and_cyclic_nodes() {
        let mut u = Unifier::new();
        let (weak, scheme_ty) = u.in_region(|u| {
            let poly = u.fresh_kinded(Kind::Number);
            let weak = u.fresh_ty();
            u.mark_weak(weak, &WeakSource::boundary("from-json"));
            let cyc = u.fresh_ty();
            let cyc_rec = closed_record_id(u, &[("val", poly), ("next", cyc)]);
            u.unify_ty(cyc, cyc_rec).unwrap();
            let body = u.pure(weak);
            let fun = u.fun(cyc, body);
            (weak, u.thunk(fun))
        });

        let generalized = u.generalize(scheme_ty);
        // Two instantiations share `weak` (rank 0) but get independent `poly` and cyclic nodes.
        let i1 = u.instantiate(generalized);
        let i2 = u.instantiate(generalized);
        let (ValDesc::Thunk(c1), ValDesc::Thunk(c2)) =
            (u.root_slot(u.root(i1)).desc, u.root_slot(u.root(i2)).desc)
        else {
            panic!("expected thunks");
        };
        let (CompHead::Fun(arg1, ret1), CompHead::Fun(arg2, ret2)) =
            (u.inspect_comp(c1), u.inspect_comp(c2))
        else {
            panic!("expected funs");
        };
        assert_ne!(u.root(arg1), u.root(arg2));
        let (CompHead::Return(_, res1), CompHead::Return(_, res2)) =
            (u.inspect_comp(ret1), u.inspect_comp(ret2))
        else {
            panic!("expected returns");
        };
        assert_eq!(u.root(res1), u.root(res2));
        assert_eq!(u.root(res1), u.root(weak));

        // Snapshot the scheme, import into a fresh Unifier, and verify weak vs quantified.
        let closed = u.snapshot_scheme(generalized);
        assert_eq!(closed.weak(), vec![Var::Ty(TyVar(u.root(weak).0))]);
        assert!(closed.delays_weak());

        let mut next = Unifier::new();
        next.enter();
        let imported = next.import_scheme(&closed);
        assert_eq!(
            next.undecided_source_in_scheme(imported),
            Some(WeakSource::Residual)
        );
        let a = next.instantiate(imported);
        let b = next.instantiate(imported);
        // Fixing the shared weak return in `a` fixes it in `b` too.
        let ValDesc::Thunk(ca) = next.root_slot(next.root(a)).desc else {
            panic!("thunk")
        };
        let ValDesc::Thunk(cb) = next.root_slot(next.root(b)).desc else {
            panic!("thunk")
        };
        let CompHead::Fun(_, ra) = next.inspect_comp(ca) else {
            panic!("fun")
        };
        let CompHead::Fun(_, rb) = next.inspect_comp(cb) else {
            panic!("fun")
        };
        let CompHead::Return(_, wa) = next.inspect_comp(ra) else {
            panic!("ret")
        };
        let CompHead::Return(_, wb) = next.inspect_comp(rb) else {
            panic!("ret")
        };
        let int = next.int();
        next.unify_ty(wa, int).unwrap();
        assert_eq!(next.shown_ty(wb), "Integer");
        assert_eq!(next.undecided_source_in_scheme(imported), None);
        assert_eq!(
            next.weak_source_in([imported.0]),
            Some(WeakSource::Residual)
        );

        let mono = next.monomorphic(int);
        let inst = next.instantiate(mono);
        assert_eq!(next.shown_ty(inst), "Integer");
        assert_eq!(next.snapshot_scheme(mono).weak(), []);
    }

    #[test]
    fn snapshot_site_preserves_independent_witnesses_and_shared_dag_nodes() {
        let mut u = Unifier::new();
        let (narrowed, fixed1, fixed2) = (
            Span::new(FileId::DUMMY, 1, 2),
            Span::new(FileId::DUMMY, 5, 6),
            Span::new(FileId::DUMMY, 9, 10),
        );
        u.at = Some(narrowed);
        let kinded = u.fresh_kinded(Kind::Number);

        u.at = Some(fixed1);
        let b1 = u.fresh_ty();
        let int1 = u.int();
        u.unify_ty(b1, int1).unwrap();

        u.at = Some(fixed2);
        let b2 = u.fresh_ty();
        let int2 = u.int();
        u.unify_ty(b2, int2).unwrap();

        let rec = closed_record_id(
            &mut u,
            &[("k1", kinded), ("k2", kinded), ("b1", b1), ("b2", b2)],
        );
        let site = u.snapshot_site(rec, UnitId::fresh());
        let ValShape::Record(fields) = &site[site.root()].shape else {
            panic!("record");
        };
        let id_of = |name: &str| fields.labels.iter().find(|(l, _)| l == name).unwrap().1;
        assert_eq!(id_of("k1"), id_of("k2"));
        assert_eq!(site[id_of("k1")].witness, Some(narrowed));
        assert_eq!(site[id_of("b1")].witness, Some(fixed1));
        assert_eq!(site[id_of("b2")].witness, Some(fixed2));

        // 40-level shared DAG snapshots in linear node count.
        let base = u.fresh_kinded(Kind::Comparable);
        let dag = (0..40).fold(base, |t, _| closed_record_id(&mut u, &[("a", t), ("b", t)]));
        let dag_site = u.snapshot_site(dag, UnitId::fresh());
        assert_eq!(dag_site.vals().len(), 41);
    }

    #[test]
    fn depth_limit_counts_row_and_arrow_tails_as_width_and_rejects_deep_nesting() {
        let mut u = Unifier::new();
        // 600-field wide record succeeds.
        let mut wide_row = u.empty_row();
        for i in 0..600 {
            let int = u.int();
            wide_row = u.extend_row(field(&format!("f{i}")), int, wide_row);
        }
        let wide_rec = u.record(wide_row);
        let v = u.fresh_ty();
        u.unify_ty(v, wide_rec).unwrap();

        // 600-parameter curried function succeeds.
        let int = u.int();
        let ret = u.pure(int);
        let params: Vec<TyId> = (0..600).map(|_| u.int()).collect();
        let wide_fun = u.arrows(params, ret);
        let vc = u.fresh_comp();
        u.unify_comp(vc, wide_fun).unwrap();

        // 513-deep nested list is refused as TypeTooDeep.
        let mut deep = u.int();
        for _ in 0..=MAX_UNIFY_DEPTH {
            deep = u.list(deep);
        }
        let vd = u.fresh_ty();
        assert!(matches!(
            u.unify_ty(vd, deep).map_err(|e| e.kind),
            Err(TypeErrorKind::TypeTooDeep)
        ));
        assert_eq!(u.inspect_ty_head(vd), None);
    }

    /// `x : U (F y)` and `y : U c`: uniting them makes `x` return itself.
    fn returns_itself_through_a_thunk(u: &mut Unifier) -> (TyId, TyId) {
        let c = u.fresh_comp();
        let y = u.thunk(c);
        let g = u.fresh_grade();
        let ret = u.ret(g, y);
        (u.thunk(ret), y)
    }

    /// `f : U (a → U (b → k))`-shaped: `f1 = a → f2` and `f2 = b → k`.
    fn returns_itself_through_an_arrow(u: &mut Unifier) -> (TyId, TyId) {
        let (a, b, k) = (u.fresh_ty(), u.fresh_ty(), u.fresh_comp());
        let f2 = u.fun(b, k);
        let f1 = u.fun(a, f2);
        (u.thunk(f1), u.thunk(f2))
    }

    #[test]
    fn data_free_cycles_closed_by_merges_are_refused_in_either_order() {
        for shape in [
            returns_itself_through_a_thunk,
            returns_itself_through_an_arrow,
        ] {
            for flip in [false, true] {
                let mut u = Unifier::new();
                let (p, q) = shape(&mut u);
                let (l, r) = if flip { (q, p) } else { (p, q) };
                let slots = u.slots();
                assert!(matches!(
                    u.unify_ty(l, r).map_err(|e| e.kind),
                    Err(TypeErrorKind::CyclicType {
                        via: CycleVia::Returns
                    })
                ));
                assert_eq!(u.slots(), slots);
                assert_ne!(u.root(l), u.root(r));
            }
        }
    }

    #[test]
    fn depth_guard_on_a_shared_dag_closed_into_a_list_cycle_is_linear() {
        let mut u = Unifier::new();
        let base = u.fresh_ty();
        let dag = (0..60).fold(base, |t, _| closed_record_id(&mut u, &[("a", t), ("b", t)]));
        let list = u.list(dag);
        u.unify_ty(base, list).unwrap();
        let v = u.fresh_ty();
        u.unify_ty(v, dag).unwrap();
        assert_eq!(u.root(v), u.root(dag));
    }

    #[test]
    fn bind_comp_records_its_commitment_witness_on_shape_clash() {
        let mut u = Unifier::new();
        let span = Span::new(FileId::DUMMY, 3, 7);
        let c = u.fresh_comp();
        let int = u.int();
        let ret = u.pure(int);
        u.at = Some(span);
        u.unify_comp(c, ret).unwrap();
        let cmd = u.command();
        assert_eq!(u.unify_comp(c, cmd).unwrap_err().committed_at, Some(span));
    }

    #[test]
    fn weak_provenance_propagates_through_unification_in_either_order() {
        let source = WeakSource::boundary("from-json");
        for flip in [false, true] {
            let mut u = Unifier::new();
            let weak = u.fresh_ty();
            u.mark_weak(weak, &source);
            let (free, elem) = u.in_region(|u| {
                let free = u.fresh_ty();
                let elem = u.fresh_ty();
                let list = u.list(elem);
                u.unify_ty(free, list).unwrap();
                (free, elem)
            });
            let (l, r) = if flip { (free, weak) } else { (weak, free) };
            u.unify_ty(l, r).unwrap();
            for id in [weak, free, elem] {
                assert_eq!(u.weak_source_in([id]), Some(source.clone()));
                assert_eq!(u.root_slot(u.root(id)).rank, WEAK);
            }
        }
    }

    #[test]
    fn top_level_free_nodes_stay_monomorphic_without_becoming_weak() {
        let mut u = Unifier::new();
        let top = u.fresh_ty();
        assert_eq!(u.root_slot(u.root(top)).rank, TOP);
        let scheme = u.in_region(|u| {
            let elem = u.fresh_ty();
            let list = u.list(elem);
            u.unify_ty(elem, top).unwrap();
            list
        });
        let scheme = u.generalize(scheme);
        assert_eq!(u.weak_source_in([scheme.0]), None);
        assert_eq!(u.undecided_source_in_scheme(scheme), None);
        assert!(!u.snapshot_scheme(scheme).has_weak());
        // Still monomorphic across instantiations in this unit.
        let a = u.instantiate(scheme);
        let b = u.instantiate(scheme);
        let int_list = {
            let i = u.int();
            u.list(i)
        };
        let str_list = {
            let s = u.string();
            u.list(s)
        };
        u.unify_ty(a, int_list).unwrap();
        assert!(u.unify_ty(b, str_list).is_err());
    }
}
