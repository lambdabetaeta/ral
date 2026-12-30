//! First-order graph union-find unifier over value types, computation types,
//! rows, and grades (Pottier & Rémy Ch. 10 / Huet 1976).
//!
//! Each sort's terms live as nodes in that sort's union-find arena, so an id
//! names a class of its own sort only.  Classes unite by size under a
//! path-compressing `find` (amortised O(α(n)); the non-compressing `root` is
//! O(log n)).  Compound constructors unite before recursing (Hopcroft–Karp /
//! Huet), so equi-recursive cycles — including differently anchored streams —
//! terminate: a merge removes a class, and a bind a free one, to which it gives
//! the other's description, so that each variable keeps the span that fixed it.
//! A list, map, record or variant that a scheme holds and no use copies is not
//! united: the pair is remembered for the one equation, which ends the same
//! way, there being finitely many pairs.
//! Binds and constructor merges
//! walk the involved structure for cycle, depth, and kind checks. Cycles must
//! cross data (`List`, `Map`, `Record`, `Variant`); row spines stay finite.
//! `unify_*` mutations roll back atomically on error.

use super::error::{CycleVia, TypeErrorKind, UnifyError, UnifyResult};
use crate::ir::is_synthetic;
use crate::source::Span;
use crate::syntax::Name;
// Row and curried arrow tails count as width against the ceiling, not depth.
use crate::ty::MAX_UNIFY_DEPTH;
use crate::ty::{Head, Kind, Label, on_graph_stack};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::num::NonZeroU32;
use std::ops::ControlFlow;
use std::sync::Arc;

mod graph;
mod store;

use store::{ClassEntry, Rank, Root, Sort, Undo, impl_sort};

/// Top-level region depth.
pub(crate) const TOP: NonZeroU32 = NonZeroU32::MIN;

/// What made a variable weak, so a mismatch on it can say which use shares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeakSource {
    /// The result of a boundary, named as the program spells it.
    Boundary { name: Arc<str>, span: Option<Span> },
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
    Fun(Param, TyId, CompId),
}

/// What an arrow's functions call its parameter, as an index into
/// `Unifier::params`, for messages alone.
type Param = Option<u32>;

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

    /// A constructor with no children.
    const fn is_leaf(self) -> bool {
        matches!(
            self,
            Self::Unit | Self::Bool | Self::Int | Self::Float | Self::String | Self::Bytes
        )
    }

    /// A free type whose kind was narrowed, which carries a witness.
    fn narrowed(&self) -> bool {
        matches!(self, Self::Free { kind } if *kind != Kind::Any)
    }
}

impl RowDesc {
    /// A link, a closed end or a deep free row, which carries a witness.
    const fn narrowed(&self) -> bool {
        !matches!(self, Self::Free { deep: false })
    }
}

impl_sort!(TyId, ValDesc, tys, Ty);
impl_sort!(CompId, CompDesc, comps, Comp);
impl_sort!(RowId, RowDesc, rows, Row);
impl_sort!(GradeId, GradeDesc, grades, Grade);

/// A parameter's name, if the program gives it one.
pub(crate) fn named(param: &Name) -> Option<Name> {
    (!is_synthetic(param) && &**param != "_").then(|| param.clone())
}

#[cfg_attr(test, derive(Clone))]
pub(crate) struct Unifier {
    rank: NonZeroU32,
    tys: Vec<ClassEntry<TyId>>,
    comps: Vec<ClassEntry<CompId>>,
    rows: Vec<ClassEntry<RowId>>,
    grades: Vec<ClassEntry<GradeId>>,
    /// The parameters' names; `None` is that of functions of one type which
    /// name theirs differently.
    params: Vec<Option<Name>>,
    trail: Vec<Undo>,
    tx_depth: u32,
    /// Free grades waiting on a free payload, keyed on its root: if that
    /// payload excludes `Unit`, each watching grade must be `Value`.
    grade_watchers: HashMap<TyId, Vec<GradeId>>,
    /// Scheme classes that no use copies, which one use must leave as the next
    /// finds them.  Written by `generalize` alone, outside every transaction.
    shared: HashSet<AnyId>,
    /// The pairs with a `shared` side that the equation under way compares.
    agreed: HashSet<(AnyId, AnyId)>,
    /// Untrailed per-traversal scratch for `check_depth` and `admit`.
    height: HeightScratch,
    data_walk: DataScratch,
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
            params: Vec::new(),
            trail: Vec::new(),
            tx_depth: 0,
            grade_watchers: HashMap::new(),
            shared: HashSet::new(),
            agreed: HashSet::new(),
            height: HeightScratch::default(),
            data_walk: DataScratch::default(),
            at: None,
        }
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
        self.asked_row(self.at, RowDesc::Empty)
    }

    pub(crate) fn extend_row(&mut self, label: Label, ty: TyId, rest: RowId) -> RowId {
        self.asked_row(self.at, RowDesc::Extend(label, ty, rest))
    }

    /// A link or the end of a row, which `witness` asked for.
    fn asked_row(&mut self, witness: Option<Span>, desc: RowDesc) -> RowId {
        self.alloc_raw(Rank::Region(self.rank), witness, desc)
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

    /// A producer of a value, which the span in force commits it to being.
    pub(crate) fn pure(&mut self, ty: TyId) -> CompId {
        let grade = self.alloc_raw(Rank::Region(self.rank), self.at, GradeDesc::Value);
        self.ret(grade, ty)
    }

    pub(crate) fn command(&mut self) -> CompId {
        let g = self.output_grade();
        let u = self.unit();
        self.ret(g, u)
    }

    pub(crate) fn fun(&mut self, param: TyId, body: CompId) -> CompId {
        self.alloc(CompDesc::Fun(None, param, body))
    }

    /// The type of a function that names its parameter `name`.
    pub(crate) fn lambda(&mut self, name: &Name, param: TyId, body: CompId) -> CompId {
        let name = named(name).map(|name| self.param(Some(name)));
        self.alloc(CompDesc::Fun(name, param, body))
    }

    fn param(&mut self, name: Option<Name>) -> u32 {
        self.params.push(name);
        u32::try_from(self.params.len() - 1).expect("fewer names than nodes")
    }

    /// The parameter of the arrow `comp`, as its functions name it.
    pub(crate) fn param_name(&self, comp: CompId) -> Option<Name> {
        match *self.desc(comp) {
            CompDesc::Fun(Some(at), ..) => self.params[at as usize].clone(),
            _ => None,
        }
    }

    /// The name of one arrow in place of two.
    fn one_param(&mut self, a: Param, b: Param) -> Param {
        match a.zip(b) {
            None => a.or(b),
            Some((a, b)) if self.params[a as usize] == self.params[b as usize] => Some(a),
            Some(_) => Some(self.param(None)),
        }
    }

    /// `comp`'s parameters, each with its name, and what its arrows end at.
    pub(crate) fn spine(&self, mut comp: CompId) -> (Vec<(Option<Name>, TyId)>, CompId) {
        let mut params = Vec::new();
        while let CompHead::Fun(param, rest) = self.inspect_comp(comp) {
            params.push((self.param_name(comp), param));
            comp = rest;
        }
        (params, comp)
    }

    /// The names of `comp`'s parameters.
    pub(crate) fn param_names(&self, comp: CompId) -> Vec<Option<Name>> {
        self.spine(comp)
            .0
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// What made `ty` what it is.
    pub(crate) fn witness(&self, ty: TyId) -> Option<Span> {
        self.root_slot(self.root(ty)).witness
    }

    /// Whether `a` and `b` are one class.
    pub(crate) fn same_ty(&self, a: TyId, b: TyId) -> bool {
        self.root(a) == self.root(b)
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
        self.alloc_raw(Rank::Region(self.rank), witness, desc)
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
        self.alloc_raw(Rank::Region(self.rank), witness, desc)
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
            CompDesc::Fun(_, param, body) => CompHead::Fun(param, body),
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

    pub(crate) fn inspect_list(&self, id: TyId) -> Option<TyId> {
        match *self.desc(id) {
            ValDesc::List(elem) => Some(elem),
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
            weak: (nodes.into_iter()).find_map(|n| self.weak_source(self.canonical(n.into()))),
            committed_at: None,
            payload: None,
        })
    }

    fn comp_clash(&self, kind: TypeErrorKind, [ra, rb]: [CompId; 2]) -> Box<UnifyError> {
        Box::new(UnifyError {
            kind,
            weak: self.weak_source_in([ra, rb]),
            committed_at: self.committed_span(ra).or_else(|| self.committed_span(rb)),
            payload: None,
        })
    }

    /// What committed `comp` to returning a value.
    pub(crate) fn committed_span(&self, comp: CompId) -> Option<Span> {
        match *self.desc(comp) {
            CompDesc::Return(g, _) if self.inspect_grade(g) == GradeHead::Value => {
                self.root_slot(self.root(g)).witness
            }
            _ => None,
        }
    }

    /// What `tag` carries in two variant types, beneath equal list depths.
    pub(crate) fn variant_payload_at(
        &self,
        declared: TyId,
        found: TyId,
        tag: &str,
    ) -> Option<(TyId, TyId)> {
        self.payload_at(declared, found, true, tag)
    }

    /// The field `label` of two record types, beneath equal list depths.
    pub(crate) fn record_field_at(
        &self,
        declared: TyId,
        found: TyId,
        label: &str,
    ) -> Option<(TyId, TyId)> {
        self.payload_at(declared, found, false, label)
    }

    fn payload_at(
        &self,
        mut declared: TyId,
        mut found: TyId,
        is_variant: bool,
        name: &str,
    ) -> Option<(TyId, TyId)> {
        // Bounded: a list type may be cyclic.
        for _ in 0..self.tys.len() {
            match (self.desc(declared), self.desc(found), is_variant) {
                (ValDesc::List(d), ValDesc::List(f), _) => {
                    declared = *d;
                    found = *f;
                }
                (ValDesc::Variant(d), ValDesc::Variant(f), true)
                | (ValDesc::Record(d), ValDesc::Record(f), false) => {
                    return Some((
                        self.row_payload(*d, is_variant, name)?,
                        self.row_payload(*f, is_variant, name)?,
                    ));
                }
                _ => return None,
            }
        }
        None
    }

    fn row_payload(&self, mut row: RowId, is_variant: bool, name: &str) -> Option<TyId> {
        while let RowDesc::Extend(label, payload, rest) = self.desc(row) {
            if matches!(label, Label::Case(_)) == is_variant && label.name() == name {
                return Some(*payload);
            }
            row = *rest;
        }
        None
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
        let g_rank = self.root_slot(gr).rank.clone();
        if self.excludes_unit(payload) {
            if g_rank != Rank::Generic {
                self.bind_grade_value(gr);
            }
            return;
        }
        let pr = self.find(payload);
        if g_rank == Rank::Generic || self.root_slot(pr).rank == Rank::Generic {
            return;
        }
        if matches!(self.root_slot(pr).desc, ValDesc::Free { .. }) {
            // The grade retains its payload, not the other way round.
            self.lower(pr, &g_rank);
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
                CompDesc::Fun(_, a, b) => [Some(a.into()), Some(b.into())],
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

    /// Root `r`'s rank, whatever its sort.
    fn rank_of(&self, r: AnyId) -> &Rank {
        match r {
            AnyId::Ty(t) => &self.root_slot(t).rank,
            AnyId::Comp(c) => &self.root_slot(c).rank,
            AnyId::Row(row) => &self.root_slot(row).rank,
            AnyId::Grade(g) => &self.root_slot(g).rank,
        }
    }

    /// Rewrites root `r`'s rank, whatever its sort.
    fn set_rank(&mut self, r: AnyId, rank: Rank) {
        match r {
            AnyId::Ty(t) => self.update(t, |root| root.rank = rank),
            AnyId::Comp(c) => self.update(c, |root| root.rank = rank),
            AnyId::Row(row) => self.update(row, |root| root.rank = rank),
            AnyId::Grade(g) => self.update(g, |root| root.rank = rank),
        }
    }

    /// Roots reachable from `starts` through roots satisfying `enter`, depth
    /// first and left to right; a root failing `enter` is neither listed nor
    /// walked through.
    fn reach(
        &self,
        starts: impl IntoIterator<Item = AnyId>,
        enter: impl Fn(AnyId) -> bool,
    ) -> Vec<AnyId> {
        let mut stack: Vec<_> = starts.into_iter().collect();
        stack.reverse();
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

    /// Lowers what `start` reaches to `target`.  A `shared` class is passed
    /// through and keeps its rank, for the use that lowers did not make it.
    fn lower(&mut self, start: impl Into<AnyId>, target: &Rank) {
        if matches!(target, Rank::Generic) {
            return;
        }
        let mut roots = self.reach([start.into()], |r| self.rank_of(r).needs_lower(target));
        roots.retain(|r| !self.shared.contains(r));
        for r in roots {
            self.set_rank(r, target.clone());
        }
    }

    /// Only what is free is undecided: a decoder's own list or record is not.
    pub(crate) fn mark_weak(&mut self, ty: TyId, source: &WeakSource) {
        let mut free = self.reach([ty.into()], |_| true);
        free.retain(|r| self.is_free(*r));
        for r in free {
            self.lower(r, &Rank::Weak(source.clone()));
        }
    }

    /// Whether root `r` is a type, a computation or a row still free; grades
    /// are always quantified.
    fn is_free(&self, r: AnyId) -> bool {
        match r {
            AnyId::Ty(t) => matches!(self.root_slot(t).desc, ValDesc::Free { .. }),
            AnyId::Comp(c) => matches!(self.root_slot(c).desc, CompDesc::Free),
            AnyId::Row(row) => matches!(self.root_slot(row).desc, RowDesc::Free { .. }),
            AnyId::Grade(_) => false,
        }
    }

    /// The first provenance reachable from any of `nodes`.
    fn weak_source_in(
        &self,
        nodes: impl IntoIterator<Item = impl Into<AnyId>>,
    ) -> Option<WeakSource> {
        self.reach(nodes.into_iter().map(Into::into), |_| true)
            .into_iter()
            .find_map(|r| self.weak_source(r))
    }

    fn weak_source(&self, root: AnyId) -> Option<WeakSource> {
        match self.rank_of(root) {
            Rank::Weak(source) => Some(source.clone()),
            Rank::Region(_) | Rank::Generic => None,
        }
    }

    /// The source of a weak free node in `scheme`, one beneath a thunk or
    /// handle if there is one.
    pub(crate) fn undecided_source_in_scheme(&self, scheme: SchemeId) -> Option<WeakSource> {
        let delays = |r: &AnyId| {
            matches!(r, AnyId::Ty(t)
                if matches!(self.root_slot(*t).desc, ValDesc::Thunk(_) | ValDesc::Handle(..)))
        };
        let all = self.reach([scheme.0.into()], |_| true);
        let delayed = self.reach(all.iter().copied().filter(delays), |_| true);
        delayed
            .into_iter()
            .chain(all)
            .filter(|r| self.is_free(*r))
            .find_map(|r| self.weak_source(r))
    }

    // --- Generalize & instantiate ---

    pub(crate) fn monomorphic(&self, ty: TyId) -> SchemeId {
        let r = self.root(ty);
        debug_assert!(
            match self.root_slot(r).rank {
                Rank::Weak(_) => true,
                Rank::Region(d) => d <= self.rank,
                Rank::Generic => false,
            },
            "monomorphic scheme cannot wrap a deeper region's node"
        );
        SchemeId(r)
    }

    /// The schemes of `tys`, generalised together, for they may share nodes.
    /// Of this region's nodes those that reach a variable or a grade become
    /// generic. The rest, plain data, is shared by every use: were it copied, a
    /// record that holds one value twice would double.
    pub(crate) fn generalize(&mut self, tys: &[TyId]) -> Vec<SchemeId> {
        let rank = self.rank;
        let mut ids = self.reach(
            tys.iter().map(|&ty| ty.into()),
            |id| matches!(self.rank_of(id), Rank::Region(region) if *region > rank),
        );
        let mut parents: HashMap<AnyId, Vec<AnyId>> = HashMap::new();
        for &id in &ids {
            for child in self.children(id) {
                parents.entry(self.canonical(child)).or_default().push(id);
            }
        }
        for &id in &ids {
            self.set_rank(id, Rank::Region(rank));
            self.shared.insert(id);
        }
        ids.retain(|&id| self.is_free(id) || matches!(id, AnyId::Grade(_)));
        while let Some(id) = ids.pop() {
            self.set_rank(id, Rank::Generic);
            self.shared.remove(&id);
            ids.extend(parents.remove(&id).into_iter().flatten());
        }
        tys.iter().map(|&ty| SchemeId(self.root(ty))).collect()
    }

    /// The adjunction's counit `F (U C) → C` at `comp`: its `C`, if `comp`
    /// is a producer whose payload can be a thunk.
    pub(crate) fn counit(&mut self, comp: CompId) -> Option<CompId> {
        let CompHead::Return(_, payload) = self.inspect_comp(comp) else {
            return None;
        };
        let body = self.fresh_comp();
        let thunk = self.thunk(body);
        self.unify_ty(payload, thunk).is_ok().then_some(body)
    }

    /// Whether `comp` occurs in any of `tys`.
    pub(crate) fn occurs_in(&self, comp: CompId, tys: impl IntoIterator<Item = TyId>) -> bool {
        self.reach(tys.into_iter().map(Into::into), |_| true)
            .contains(&self.root(comp).into())
    }

    /// Whether `scheme` is `∀α:any. A… → F α` with no `α` among the `A…`: by
    /// parametricity such a computation never returns.
    pub(crate) fn never_returns(&self, scheme: SchemeId) -> bool {
        let Some(body) = self.inspect_thunk(scheme.0) else {
            return false;
        };
        let (params, comp) = self.spine(body);
        let CompHead::Return(_, result) = self.inspect_comp(comp) else {
            return false;
        };
        let result = self.root(result);
        matches!(
            self.root_slot(result).desc,
            ValDesc::Free { kind: Kind::Any }
        ) && self.root_slot(result).rank == Rank::Generic
            && !self
                .reach(params.into_iter().map(|(_, param)| param.into()), |_| true)
                .contains(&result.into())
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
        if root.rank != Rank::Generic {
            return ControlFlow::Break(r);
        }
        let desc = root.desc.clone();
        // What a declared type asks for is witnessed by the use.
        let witness = root.witness.or_else(|| self.at.filter(|_| narrowed(&desc)));
        let copy = self.alloc_raw(Rank::Region(self.rank), witness, desc.clone());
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
        let g = self.find(grade);
        let grade = match self.root_slot(g) {
            // Without the witness, for what committed it committed it alone.
            root if root.rank == Rank::Generic => {
                let desc = root.desc;
                *copies.grades.entry(g).or_insert_with(|| self.alloc(desc))
            }
            _ => g,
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
                CompDesc::Fun(param, domain, rest) => {
                    arrows.push((copy, param, self.inst_ty(domain, copies)));
                    at = rest;
                }
            }
        };
        let head = arrows.first().map_or(end, |&(copy, ..)| copy);
        arrows
            .into_iter()
            .rev()
            .fold(end, |rest, (copy, param, domain)| {
                self.fill(copy, CompDesc::Fun(param, domain, rest));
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

    /// One equation, as one transaction.
    fn equation(&mut self, f: impl FnOnce(&mut Self) -> UnifyResult) -> UnifyResult {
        self.agreed.clear();
        self.transactional(f)
    }

    /// Records that `other` and `kept` are to be equal, uniting them unless one
    /// is `shared`.  False if the equation already compares them.
    fn agree(&mut self, other: TyId, kept: TyId) -> bool {
        let pair = (AnyId::from(other), AnyId::from(kept));
        if self.shared.contains(&pair.0) || self.shared.contains(&pair.1) {
            self.agreed.insert(pair)
        } else {
            self.merge_roots(other, kept);
            true
        }
    }

    pub(crate) fn unify_ty(&mut self, a: TyId, b: TyId) -> UnifyResult {
        self.equation(|u| u.unify_ty_inner(a, b, 0))
    }

    pub(crate) fn unify_comp(&mut self, a: CompId, b: CompId) -> UnifyResult {
        self.equation(|u| u.unify_comp_inner(a, b, 0))
    }

    pub(crate) fn unify_row(&mut self, a: RowId, b: RowId) -> UnifyResult {
        self.equation(|u| u.unify_row_inner(a, b, 0))
    }

    fn unify_ty_inner(&mut self, a: TyId, b: TyId, depth: u32) -> UnifyResult {
        on_graph_stack(|| self.unify_ty_step(a, b, depth)).map_err(|mut err| {
            // Of two types still being compared, a weak one had its parts from another use.
            if err.weak.is_none() && !matches!(err.kind, TypeErrorKind::TypeTooDeep) {
                err.weak = [a, b]
                    .into_iter()
                    .find_map(|ty| self.weak_source(self.root(ty).into()));
            }
            err
        })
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
                    rank: sa.rank.meet(&sb.rank),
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
            (desc_a, desc_b) if desc_a.is_leaf() && desc_a.head() == desc_b.head() => {
                // Two classes still, each with what fixed it, but one rank.
                let rank = self.root_slot(ra).rank.meet(&self.root_slot(rb).rank);
                for r in [ra, rb] {
                    self.lower(r, &rank);
                }
                Ok(())
            }
            (desc_a, desc_b) => {
                let depth = deeper(depth)?;
                match (desc_a, desc_b) {
                    (ValDesc::List(a1), ValDesc::List(b1))
                    | (ValDesc::Map(a1), ValDesc::Map(b1)) => {
                        if !self.agree(rb, ra) {
                            return Ok(());
                        }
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
                        if !self.agree(rb, ra) {
                            return Ok(());
                        }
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
        self.bind(free, structure, self.at);
        if self.excludes_unit(free) {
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
            (CompDesc::Fun(p, a1, b1), CompDesc::Fun(q, a2, b2)) => {
                let param_depth = deeper(depth)?;
                self.refuse_data_free_merge(ra.into(), rb.into())?;
                self.merge_roots(rb, ra);
                let param = self.one_param(p, q);
                if param != p {
                    let root = self.root(ra);
                    self.update(root, |root| root.desc = CompDesc::Fun(param, a1, b1));
                }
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
        self.bind(free, structure, self.at);
        Ok(())
    }

    /// Two `Handle`s or two `Return`s, roots `ra` and `rb`, as one producer.
    /// A payload too deep, cyclic or of the wrong kind says so; any other
    /// clash is `mismatch`, which shows the pair as it stood before and keeps
    /// the payloads' own clash, if that was the cause.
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
                outer.weak.clone_from(&inner.weak);
                outer.payload = Some(inner);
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
                    CompDesc::Fun(_, arg, res) => {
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

    fn height_mark(&mut self, r: AnyId) -> Option<&mut HeightMark> {
        match r {
            AnyId::Ty(t) => Some(slot_mut(&mut self.height.tys, self.tys.len(), t.ix())),
            AnyId::Comp(c) => Some(slot_mut(&mut self.height.comps, self.comps.len(), c.ix())),
            AnyId::Row(row) => Some(slot_mut(&mut self.height.rows, self.rows.len(), row.ix())),
            AnyId::Grade(_) => None,
        }
    }

    fn is_height_active(&mut self, r: AnyId) -> bool {
        let stamp = self.height.stamp;
        self.height_mark(r).is_some_and(|m| m.active_stamp == stamp)
    }

    fn set_height_active(&mut self, r: AnyId, active: bool) {
        let stamp = self.height.stamp;
        if let Some(m) = self.height_mark(r) {
            m.active_stamp = if active { stamp } else { 0 };
        }
    }

    fn height_memo(&mut self, r: AnyId) -> Option<u32> {
        let stamp = self.height.stamp;
        self.height_mark(r)
            .filter(|m| m.memo_stamp == stamp)
            .map(|m| m.height)
    }

    fn set_height_memo(&mut self, r: AnyId, height: u32) {
        let stamp = self.height.stamp;
        if let Some(m) = self.height_mark(r) {
            m.memo_stamp = stamp;
            m.height = height;
        }
    }

    fn check_depth(&mut self, root: AnyId, depth: u32) -> UnifyResult {
        self.height.begin();
        let limit = MAX_UNIFY_DEPTH.saturating_sub(depth);
        let _ = self.dag_height(root, 0, limit).ok_or_else(too_deep)?;
        Ok(())
    }

    fn dag_height(&mut self, id: AnyId, cur_depth: u32, limit: u32) -> Option<u32> {
        let r = self.canonical(id);
        if self.is_height_active(r) {
            return Some(0);
        }
        if let Some(h) = self.height_memo(r) {
            return (cur_depth.saturating_add(h) <= limit).then_some(h);
        }
        let h = on_graph_stack(|| match r {
            AnyId::Ty(t) => match self.root_slot(t).desc {
                ValDesc::List(a) | ValDesc::Map(a) | ValDesc::Handle(_, a) => {
                    self.unary_height(r, a.into(), cur_depth, limit)
                }
                ValDesc::Record(row) | ValDesc::Variant(row) => {
                    self.unary_height(r, row.into(), cur_depth, limit)
                }
                ValDesc::Thunk(c) => self.unary_height(r, c.into(), cur_depth, limit),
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
                CompDesc::Return(_, a) => self.unary_height(r, a.into(), cur_depth, limit),
                CompDesc::Fun(..) => self.arrows_height(c, cur_depth, limit),
            },
            // A row's spine is walked iteratively: its rest counts as width.
            AnyId::Row(row) => {
                let mut max_h = 0u32;
                let mut cur = row;
                while let RowDesc::Extend(_, ty, rest) = &self.root_slot(cur).desc {
                    let (ty, rest) = (*ty, *rest);
                    if cur != row
                        && let Some(h) = self.height_memo(cur.into())
                    {
                        if cur_depth.saturating_add(h) > limit {
                            return None;
                        }
                        max_h = max_h.max(h);
                        break;
                    }
                    if cur_depth >= limit {
                        return None;
                    }
                    let sub = self.dag_height(ty.into(), cur_depth + 1, limit)?;
                    max_h = max_h.max(1_u32.saturating_add(sub));
                    cur = self.root(rest);
                }
                Some(max_h)
            }
            AnyId::Grade(_) => Some(0),
        })?;
        // A depth guard: back-edges count 0, so a memoised height under a cycle only under-counts.
        self.set_height_memo(r, h);
        Some(h)
    }

    /// A curried arrow's spine, walked iteratively: its tail counts as width.
    fn arrows_height(&mut self, fun: CompId, cur_depth: u32, limit: u32) -> Option<u32> {
        let mut max_h = 0u32;
        let mut cur = fun;
        let mut spine = Vec::new();
        while !self.is_height_active(cur.into()) {
            if cur != fun
                && let Some(h) = self.height_memo(cur.into())
            {
                if cur_depth.saturating_add(h) > limit {
                    return None;
                }
                max_h = max_h.max(h);
                break;
            }
            self.set_height_active(cur.into(), true);
            spine.push(cur);
            let desc = self.root_slot(cur).desc;
            let payload = match desc {
                CompDesc::Fun(_, arg, _) | CompDesc::Return(_, arg) => arg,
                CompDesc::Free => break,
            };
            if cur_depth >= limit {
                return None;
            }
            let sub = self.dag_height(payload.into(), cur_depth + 1, limit)?;
            max_h = max_h.max(1_u32.saturating_add(sub));
            match desc {
                CompDesc::Fun(_, _, res) => cur = self.root(res),
                CompDesc::Return(..) | CompDesc::Free => break,
            }
        }
        for s in spine {
            self.set_height_active(s.into(), false);
        }
        Some(max_h)
    }

    fn unary_height(
        &mut self,
        root: AnyId,
        child: AnyId,
        cur_depth: u32,
        limit: u32,
    ) -> Option<u32> {
        if cur_depth >= limit {
            return None;
        }
        self.set_height_active(root, true);
        let sub = self.dag_height(child, cur_depth + 1, limit)?;
        self.set_height_active(root, false);
        Some(1_u32.saturating_add(sub))
    }

    fn mark_data_ty(&mut self, r: TyId) -> bool {
        mark_stamp(
            &mut self.data_walk.tys,
            self.tys.len(),
            self.data_walk.stamp,
            r.ix(),
        )
    }

    fn mark_data_row(&mut self, r: RowId) -> bool {
        mark_stamp(
            &mut self.data_walk.rows,
            self.rows.len(),
            self.data_walk.stamp,
            r.ix(),
        )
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
            self.data_walk.begin();
            self.mark_data_ty(free_root);
            let mut walk = DataWalk {
                source: free_root.into(),
                witness,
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
        self.data_walk.begin();
        let mut walk = DataWalk {
            source: row_root.into(),
            witness,
            owed_tys: Vec::new(),
            owed_rows: Vec::new(),
        };
        self.data_row(val_root, &mut walk)?;
        self.impose_data(walk.owed_tys, walk.owed_rows, witness);
        Ok(())
    }

    fn data_ty(&mut self, id: TyId, walk: &mut DataWalk) -> UnifyResult {
        on_graph_stack(|| self.data_ty_step(id, walk))
    }

    fn data_ty_step(&mut self, id: TyId, walk: &mut DataWalk) -> UnifyResult {
        let r = self.root(id);
        if !self.mark_data_ty(r) {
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

    fn data_row(&mut self, id: RowId, walk: &mut DataWalk) -> UnifyResult {
        let mut cur = self.root(id);
        loop {
            if !self.mark_data_row(cur) {
                return Ok(());
            }
            match &self.root_slot(cur).desc {
                RowDesc::Empty => return Ok(()),
                RowDesc::Free { .. } => {
                    walk.owed_rows.push(cur);
                    return Ok(());
                }
                RowDesc::Extend(_, ty, rest) => {
                    let (ty, rest) = (*ty, *rest);
                    self.data_ty(ty, walk)?;
                    cur = self.root(rest);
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

    fn row_spine(&self, start: RowId) -> (Vec<(RowId, Label, TyId)>, RowId) {
        let mut links = Vec::new();
        let mut cur = self.root(start);
        loop {
            match &self.root_slot(cur).desc {
                RowDesc::Extend(label, ty, rest) => {
                    links.push((cur, label.clone(), *ty));
                    cur = self.root(*rest);
                }
                RowDesc::Free { .. } | RowDesc::Empty => return (links, cur),
            }
        }
    }

    fn unify_row_inner(&mut self, a: RowId, b: RowId, depth: u32) -> UnifyResult {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return Ok(());
        }
        let (links_a, end_a) = self.row_spine(ra);
        let (links_b, end_b) = self.row_spine(rb);
        let [tail_a, tail_b] =
            [end_a, end_b].map(|end| matches!(self.desc(end), RowDesc::Free { .. }).then_some(end));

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
            let mut known: Vec<_> = links_a.iter().map(|(_, l, _)| l.to_string()).collect();
            known.sort_unstable();
            return Err(self.clash(
                TypeErrorKind::RowExtraField {
                    label: links_b[j].1.clone(),
                    known,
                },
                [ra, rb],
            ));
        }
        if tail_b.is_none()
            && let Some(&i) = left.first()
        {
            return Err(self.clash(
                TypeErrorKind::RowMissingField {
                    label: links_a[i].1.clone(),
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
                (None, _) => end_a,
                (_, None) => end_b,
            };
            if let Some(v) = tail_a {
                let row = self.leftover(&links_b, end_b, &right, rest);
                self.equate_tail(v, row, depth)?;
            }
            if let Some(v) = tail_b {
                let row = self.leftover(&links_a, end_a, &left, rest);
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
        end: RowId,
        picks: &[usize],
        rest: RowId,
    ) -> RowId {
        let start = links.len() - picks.len();
        if self.root(rest) == self.root(end) && picks.first().is_none_or(|&k| k == start) {
            return links.get(start).map_or(rest, |&(id, ..)| id);
        }
        picks.iter().rev().fold(rest, |acc, &k| {
            let (link, label, ty) = &links[k];
            let witness = self.root_slot(self.root(*link)).witness;
            self.asked_row(witness, RowDesc::Extend(label.clone(), *ty, acc))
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
                rank: sa.rank.meet(&sb.rank),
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
        // One use asked for this part of both rows.
        let asked = self.root_slot(rb).witness.or(self.at);
        self.bind(va, rb, asked);
        Ok(())
    }
}

fn too_deep() -> Box<UnifyError> {
    Box::new(UnifyError {
        kind: TypeErrorKind::TypeTooDeep,
        weak: None,
        committed_at: None,
        payload: None,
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

fn next_stamp(stamp: &mut u32, clear: impl FnOnce()) -> u32 {
    if *stamp == u32::MAX {
        clear();
        *stamp = 1;
    } else {
        *stamp += 1;
    }
    *stamp
}

fn slot_mut<T: Copy + Default>(buf: &mut Vec<T>, arena_len: usize, ix: usize) -> &mut T {
    if ix >= buf.len() {
        buf.resize(arena_len, T::default());
    }
    &mut buf[ix]
}

fn mark_stamp(buf: &mut Vec<u32>, arena_len: usize, stamp: u32, ix: usize) -> bool {
    let slot = slot_mut(buf, arena_len, ix);
    let unseen = *slot != stamp;
    *slot = stamp;
    unseen
}

#[derive(Clone, Copy, Default)]
struct HeightMark {
    active_stamp: u32,
    memo_stamp: u32,
    height: u32,
}

#[derive(Clone, Default)]
struct HeightScratch {
    stamp: u32,
    tys: Vec<HeightMark>,
    comps: Vec<HeightMark>,
    rows: Vec<HeightMark>,
}

impl HeightScratch {
    fn begin(&mut self) -> u32 {
        next_stamp(&mut self.stamp, || {
            self.tys.clear();
            self.comps.clear();
            self.rows.clear();
        })
    }
}

#[derive(Clone, Default)]
struct DataScratch {
    stamp: u32,
    tys: Vec<u32>,
    rows: Vec<u32>,
}

impl DataScratch {
    fn begin(&mut self) -> u32 {
        next_stamp(&mut self.stamp, || {
            self.tys.clear();
            self.rows.clear();
        })
    }
}

struct DataWalk {
    source: AnyId,
    witness: Option<Span>,
    owed_tys: Vec<TyId>,
    owed_rows: Vec<RowId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FileId;
    use crate::ty::{TyVar, ValShape, Var};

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
            "couldn't match type Int with type String"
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
            "couldn't match type [Int] with type [String]"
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
        assert_eq!(u.shown_ty(a), "Int");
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
        let site = u.snapshot_site(r);
        let ValShape::Record(fields) = &site[site.root()].shape else {
            panic!("expected record");
        };
        assert_eq!(fields.labels.len(), 2);
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "a" && id.item == site.root())
        );
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "b" && site[id.item].shape == ValShape::Bool)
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

    /// A row that holds data keeps holding it once united with one that need not.
    #[test]
    fn a_deep_row_stays_deep_in_either_order() {
        for deep_first in [false, true] {
            let mut u = Unifier::new();
            let (a, b) = (u.fresh_deep_row(deep_first), u.fresh_deep_row(!deep_first));
            u.unify_row(a, b).unwrap();
            let command = u.command();
            let (thunk, empty) = (u.thunk(command), u.empty_row());
            let block = u.extend_row(field("f"), thunk, empty);
            assert!(matches!(
                u.unify_row(a, block).map_err(|e| e.kind),
                Err(TypeErrorKind::KindMismatch {
                    kind: Kind::Data,
                    ..
                })
            ));
        }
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

        let ground = u.in_region(|u| {
            let string = u.string();
            closed_record_id(u, &[("a", string), ("b", string)])
        });
        let shared = u.generalize(&[ground])[0];
        assert_eq!(u.instantiate(shared), ground);

        let generalized = u.generalize(&[scheme_ty])[0];
        // Two instantiations share the weak node but get independent `poly` and cyclic nodes.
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
        assert_eq!(next.shown_ty(wb), "Int");
        assert_eq!(next.undecided_source_in_scheme(imported), None);
        assert_eq!(
            next.weak_source_in([imported.0]),
            Some(WeakSource::Residual)
        );

        let mono = next.monomorphic(int);
        let inst = next.instantiate(mono);
        assert_eq!(next.shown_ty(inst), "Int");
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
        let site = u.snapshot_site(rec);
        let ValShape::Record(fields) = &site[site.root()].shape else {
            panic!("record");
        };
        let id_of = |name: &str| {
            fields
                .labels
                .iter()
                .find(|(l, _)| l == name)
                .unwrap()
                .1
                .item
        };
        assert_eq!(id_of("k1"), id_of("k2"));
        assert_eq!(site[id_of("k1")].witness, Some(narrowed));
        assert_eq!(site[id_of("b1")].witness, Some(fixed1));
        assert_eq!(site[id_of("b2")].witness, Some(fixed2));

        // 40-level shared DAG snapshots in linear node count.
        let base = u.fresh_kinded(Kind::Numeric);
        let dag = (0..40).fold(base, |t, _| closed_record_id(&mut u, &[("a", t), ("b", t)]));
        let dag_site = u.snapshot_site(dag);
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
        assert_eq!(u.inspect_ty_head(v), Some(Head::Record));
    }

    /// Two variables fixed alike keep each its own span, and so do their copies;
    /// an arrow keeps its parameter's name from scheme to scheme.
    #[test]
    fn a_variables_witness_and_a_parameters_name_survive_generalisation() {
        let mut u = Unifier::new();
        let at = |start| Some(Span::new(FileId::DUMMY, start, start + 1));
        let scheme = u.in_region(|u| {
            let (first, second) = (u.fresh_ty(), u.fresh_ty());
            let int = u.int();
            for (var, start) in [(first, 1), (second, 2)] {
                u.at = at(start);
                u.unify_ty(var, int).unwrap();
            }
            let ret = u.pure(second);
            let named = u.lambda(&"n".into(), first, ret);
            u.thunk(named)
        });
        let scheme = u.generalize(&[scheme])[0];
        u.at = at(9);
        let copy = u.instantiate(scheme);
        let stored = u.snapshot_scheme(scheme);
        let stored = u.import_scheme(&stored);
        let stored = u.instantiate(stored);
        for (ty, witnesses) in [(copy, [at(1), at(2)]), (stored, [None, None])] {
            let block = u.inspect_thunk(ty).unwrap();
            let (params, end) = u.spine(block);
            let CompHead::Return(_, result) = u.inspect_comp(end) else {
                panic!("a producer")
            };
            let [(Some(name), param)] = &params[..] else {
                panic!("one named parameter: {params:?}")
            };
            assert_eq!(&**name, "n");
            assert_eq!([*param, result].map(|ty| u.witness(ty)), witnesses);
        }
    }

    #[test]
    fn bind_comp_records_its_commitment_witness_on_shape_clash() {
        let mut u = Unifier::new();
        let span = Span::new(FileId::DUMMY, 3, 7);
        let c = u.fresh_comp();
        let int = u.int();
        u.at = Some(span);
        let ret = u.pure(int);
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
                assert_eq!(u.root_slot(u.root(id)).rank, Rank::Weak(source.clone()));
            }
        }
    }

    #[test]
    fn top_level_free_nodes_stay_monomorphic_without_becoming_weak() {
        let mut u = Unifier::new();
        let top = u.fresh_ty();
        assert_eq!(u.root_slot(u.root(top)).rank, Rank::Region(TOP));
        let scheme = u.in_region(|u| {
            let elem = u.fresh_ty();
            let list = u.list(elem);
            u.unify_ty(elem, top).unwrap();
            list
        });
        let scheme = u.generalize(&[scheme])[0];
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
