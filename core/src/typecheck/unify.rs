//! First-order graph union-find unifier over value types, computation types,
//! rows, and grades (Pottier & Rémy Ch. 10 / Huet 1976).
//!
//! Every term lives as a node in one union-find arena (`Vec<Slot>`).  Compound
//! constructors unite before recursing (Hopcroft–Karp / Huet), so equi-recursive
//! cycles — including differently anchored streams — terminate in O(α(n)) without
//! pair tables.  Cycles must cross data (`List`, `Map`, `Record`, `Variant`);
//! row spines stay finite.  Mutations during `unify_*` are trailed and rolled
//! back atomically on error.

use super::error::{CycleVia, TypeErrorKind};
use crate::source::Span;
use crate::ty::{
    Closed, CompTy, CompTyNode, CompTyVar, Fields, Grade, GradeShape, GradeVar, Head, Id, Kind,
    Label, Node, Row, RowNode, RowVar, Scheme, Shape, Site, Tail, Ty, TyNode, TyVar, UnitId,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Rank of generalized (quantified) nodes; finite ranks `1..` are region depths
/// and `0` marks unit-scoped weak nodes.
pub(crate) const GENERIC: u32 = u32::MAX;

/// Nesting ceiling on binding a free variable; row and curried arrow tails
/// count as width, not depth.
pub(crate) const MAX_UNIFY_DEPTH: u32 = 512;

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
pub(crate) struct SchemeId(u32);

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
struct Root {
    rank: u32,
    weak: Option<WeakSource>,
    /// Structural witness for concrete constructors; always `None` on `Free*` slots.
    witness: Option<Span>,
    desc: Desc,
}

#[derive(Clone)]
enum Slot {
    Link(u32),
    Root(Root),
}

#[derive(Clone)]
enum Desc {
    FreeTy { kind: Kind, witness: Option<Span> },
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
    FreeComp,
    Return(GradeId, TyId),
    Fun(TyId, CompId),
    FreeRow { deep: bool, witness: Option<Span> },
    EmptyRow,
    ExtendRow(Label, TyId, RowId),
    FreeGrade,
    ValueGrade,
    OutputGrade,
}

impl Desc {
    fn children(&self) -> std::iter::Flatten<std::array::IntoIter<Option<u32>, 2>> {
        let pair = match self {
            Self::List(a) | Self::Map(a) => [Some(a.0), None],
            Self::Handle(g, a) | Self::Return(g, a) => [Some(g.0), Some(a.0)],
            Self::Record(r) | Self::Variant(r) => [Some(r.0), None],
            Self::Thunk(c) => [Some(c.0), None],
            Self::Fun(a, b) => [Some(a.0), Some(b.0)],
            Self::ExtendRow(_, a, rest) => [Some(a.0), Some(rest.0)],
            Self::FreeTy { .. }
            | Self::Unit
            | Self::Bool
            | Self::Int
            | Self::Float
            | Self::String
            | Self::Bytes
            | Self::FreeComp
            | Self::FreeRow { .. }
            | Self::EmptyRow
            | Self::FreeGrade
            | Self::ValueGrade
            | Self::OutputGrade => [None, None],
        };
        pair.into_iter().flatten()
    }

    fn head(&self) -> Option<Head> {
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
            Self::FreeTy { .. } => return None,
            _ => unreachable!("non-value slot in head"),
        })
    }

    const fn is_grade(&self) -> bool {
        matches!(self, Self::FreeGrade | Self::ValueGrade | Self::OutputGrade)
    }

    const fn is_free_non_grade(&self) -> bool {
        matches!(
            self,
            Self::FreeTy { .. } | Self::FreeComp | Self::FreeRow { .. }
        )
    }
}

#[derive(Clone)]
enum Undo {
    Slot(u32, Slot),
    WatchPush(u32),
    WatchRemove(u32, Vec<GradeId>),
}

#[derive(Clone, Copy)]
struct Checkpoint {
    slots_len: usize,
    trail_len: usize,
}

#[cfg_attr(test, derive(Clone))]
pub(crate) struct Unifier {
    rank: u32,
    slots: Vec<Slot>,
    trail: Vec<Undo>,
    tx_depth: u32,
    /// Free grades waiting on a `FreeTy` payload: if that payload excludes
    /// `Unit`, each watching grade must be `Value`.
    grade_watchers: HashMap<u32, Vec<GradeId>>,
    /// The span in force: the witness of any kind narrowed or variable bound.
    pub(crate) at: Option<Span>,
}

impl Default for Unifier {
    fn default() -> Self {
        Self::new()
    }
}

impl Unifier {
    pub(crate) fn new() -> Self {
        Self {
            rank: 0,
            slots: Vec::new(),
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
        self.rank = self.rank.checked_sub(1).expect("no region to exit");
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

    fn alloc_raw(
        &mut self,
        rank: u32,
        weak: Option<WeakSource>,
        witness: Option<Span>,
        desc: Desc,
    ) -> u32 {
        let id = u32::try_from(self.slots.len()).expect("unifier arena exhausted");
        self.slots.push(Slot::Root(Root {
            rank,
            weak,
            witness,
            desc,
        }));
        id
    }

    fn alloc(&mut self, desc: Desc) -> u32 {
        self.alloc_raw(self.rank, None, None, desc)
    }

    fn root(&self, mut id: u32) -> u32 {
        while let Slot::Link(parent) = self.slots[id as usize] {
            id = parent;
        }
        id
    }

    fn root_slot(&self, root: u32) -> &Root {
        match &self.slots[root as usize] {
            Slot::Root(r) => r,
            Slot::Link(_) => unreachable!("expected canonical root slot"),
        }
    }

    fn set_slot(&mut self, id: u32, next: Slot) {
        let prev = std::mem::replace(&mut self.slots[id as usize], next);
        if self.tx_depth > 0 {
            self.trail.push(Undo::Slot(id, prev));
        }
    }

    fn find(&mut self, id: u32) -> u32 {
        match self.slots[id as usize] {
            Slot::Link(parent) => {
                let r = self.find(parent);
                if parent != r {
                    self.set_slot(id, Slot::Link(r));
                }
                r
            }
            Slot::Root(_) => id,
        }
    }

    fn transactional<T, E>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, E>) -> Result<T, E> {
        let cp = Checkpoint {
            slots_len: self.slots.len(),
            trail_len: self.trail.len(),
        };
        self.tx_depth += 1;
        let result = f(self);
        if result.is_err() {
            while self.trail.len() > cp.trail_len {
                match self.trail.pop().expect("trail above checkpoint") {
                    Undo::Slot(id, old) => {
                        if (id as usize) < cp.slots_len {
                            self.slots[id as usize] = old;
                        }
                    }
                    Undo::WatchPush(ty_root) => {
                        if let Some(list) = self.grade_watchers.get_mut(&ty_root) {
                            list.pop();
                            if list.is_empty() {
                                self.grade_watchers.remove(&ty_root);
                            }
                        }
                    }
                    Undo::WatchRemove(ty_root, old) => {
                        if (ty_root as usize) < cp.slots_len {
                            self.grade_watchers.insert(ty_root, old);
                        }
                    }
                }
            }
            self.slots.truncate(cp.slots_len);
        }
        self.tx_depth -= 1;
        if self.tx_depth == 0 {
            self.trail.clear();
        }
        result
    }

    fn push_watch(&mut self, ty_root: u32, grade: GradeId) {
        self.grade_watchers.entry(ty_root).or_default().push(grade);
        if self.tx_depth > 0 {
            self.trail.push(Undo::WatchPush(ty_root));
        }
    }

    fn take_watches(&mut self, ty_root: u32) -> Vec<GradeId> {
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
        TyId(self.alloc(Desc::Unit))
    }

    pub(crate) fn bool(&mut self) -> TyId {
        TyId(self.alloc(Desc::Bool))
    }

    pub(crate) fn int(&mut self) -> TyId {
        TyId(self.alloc(Desc::Int))
    }

    pub(crate) fn float(&mut self) -> TyId {
        TyId(self.alloc(Desc::Float))
    }

    pub(crate) fn string(&mut self) -> TyId {
        TyId(self.alloc(Desc::String))
    }

    pub(crate) fn bytes(&mut self) -> TyId {
        TyId(self.alloc(Desc::Bytes))
    }

    pub(crate) fn argv(&mut self) -> TyId {
        let s = self.string();
        self.list(s)
    }

    pub(crate) fn list(&mut self, elem: TyId) -> TyId {
        TyId(self.alloc(Desc::List(elem)))
    }

    pub(crate) fn map(&mut self, elem: TyId) -> TyId {
        TyId(self.alloc(Desc::Map(elem)))
    }

    pub(crate) fn handle(&mut self, grade: GradeId, payload: TyId) -> TyId {
        self.register_producer(grade, payload);
        TyId(self.alloc(Desc::Handle(grade, payload)))
    }

    pub(crate) fn record(&mut self, row: RowId) -> TyId {
        TyId(self.alloc(Desc::Record(row)))
    }

    pub(crate) fn variant(&mut self, row: RowId) -> TyId {
        TyId(self.alloc(Desc::Variant(row)))
    }

    pub(crate) fn thunk(&mut self, comp: CompId) -> TyId {
        TyId(self.alloc(Desc::Thunk(comp)))
    }

    pub(crate) fn empty_row(&mut self) -> RowId {
        RowId(self.alloc(Desc::EmptyRow))
    }

    pub(crate) fn extend_row(&mut self, label: Label, ty: TyId, rest: RowId) -> RowId {
        RowId(self.alloc(Desc::ExtendRow(label, ty, rest)))
    }

    pub(crate) fn value_grade(&mut self) -> GradeId {
        GradeId(self.alloc(Desc::ValueGrade))
    }

    pub(crate) fn output_grade(&mut self) -> GradeId {
        GradeId(self.alloc(Desc::OutputGrade))
    }

    pub(crate) fn bind_grade_value(&mut self, grade: GradeId) {
        let r = self.find(grade.0);
        if matches!(self.root_slot(r).desc, Desc::FreeGrade) {
            let mut root = self.root_slot(r).clone();
            root.desc = Desc::ValueGrade;
            self.set_slot(r, Slot::Root(root));
        }
    }

    pub(crate) fn ret(&mut self, grade: GradeId, ty: TyId) -> CompId {
        self.register_producer(grade, ty);
        CompId(self.alloc(Desc::Return(grade, ty)))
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
        CompId(self.alloc(Desc::Fun(param, body)))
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
        let witness = if kind == Kind::Any { None } else { self.at };
        TyId(self.alloc_raw(self.rank, None, None, Desc::FreeTy { kind, witness }))
    }

    pub(crate) fn fresh_comp(&mut self) -> CompId {
        CompId(self.alloc(Desc::FreeComp))
    }

    pub(crate) fn fresh_row(&mut self) -> RowId {
        self.fresh_deep_row(false)
    }

    pub(crate) fn fresh_deep_row(&mut self, deep: bool) -> RowId {
        let witness = if deep { self.at } else { None };
        RowId(self.alloc_raw(self.rank, None, None, Desc::FreeRow { deep, witness }))
    }

    pub(crate) fn fresh_grade(&mut self) -> GradeId {
        GradeId(self.alloc(Desc::FreeGrade))
    }

    // --- Inspection ---

    fn inspect_grade(&self, id: GradeId) -> GradeHead {
        let r = self.root(id.0);
        match self.root_slot(r).desc {
            Desc::ValueGrade => GradeHead::Value,
            Desc::OutputGrade => GradeHead::Output,
            Desc::FreeGrade => GradeHead::Free(GradeId(r)),
            _ => unreachable!("non-grade slot"),
        }
    }

    pub(crate) fn inspect_comp(&self, id: CompId) -> CompHead {
        match self.root_slot(self.root(id.0)).desc {
            Desc::Fun(param, body) => CompHead::Fun(param, body),
            Desc::Return(grade, ty) => CompHead::Return(self.inspect_grade(grade), ty),
            Desc::FreeComp => CompHead::Free,
            _ => unreachable!("non-comp slot"),
        }
    }

    pub(crate) fn inspect_ty_head(&self, id: TyId) -> Option<Head> {
        self.root_slot(self.root(id.0)).desc.head()
    }

    pub(crate) fn variant_payload_under_lists(&self, mut id: TyId, tag: &str) -> Option<TyId> {
        let mut seen = HashSet::new();
        loop {
            let r = self.root(id.0);
            if !seen.insert(r) {
                return None;
            }
            match self.root_slot(r).desc {
                Desc::List(elem) => id = elem,
                Desc::Variant(row) => {
                    let mut cur = self.root(row.0);
                    while let Desc::ExtendRow(label, payload, rest) = &self.root_slot(cur).desc {
                        if matches!(label, Label::Case(name) if name == tag) {
                            return Some(*payload);
                        }
                        cur = self.root(rest.0);
                    }
                    return None;
                }
                _ => return None,
            }
        }
    }

    // --- Producer grade improvement ---

    fn excludes_unit(&self, ty: TyId) -> bool {
        match self.root_slot(self.root(ty.0)).desc {
            Desc::Unit => false,
            Desc::FreeTy { kind, .. } => !kind.admits(Head::Unit),
            _ => true,
        }
    }

    fn register_producer(&mut self, grade: GradeId, payload: TyId) {
        let gr = self.find(grade.0);
        if !matches!(self.root_slot(gr).desc, Desc::FreeGrade) {
            return;
        }
        let g_rank = self.root_slot(gr).rank;
        if self.excludes_unit(payload) {
            if g_rank != GENERIC {
                self.bind_grade_value(GradeId(gr));
            }
            return;
        }
        let pr = self.find(payload.0);
        let p_rank = self.root_slot(pr).rank;
        if g_rank == GENERIC || p_rank == GENERIC {
            return;
        }
        if matches!(self.root_slot(pr).desc, Desc::FreeTy { .. }) {
            // The grade retains its payload, not the other way round.
            self.lower(pr, g_rank, None);
            self.push_watch(pr, GradeId(gr));
        }
    }

    fn fire_grade_watches(&mut self, ty_root: u32) -> Result<(), TypeErrorKind> {
        for grade in self.take_watches(ty_root) {
            let gr = self.find(grade.0);
            match self.root_slot(gr).desc {
                Desc::FreeGrade => self.bind_grade_value(GradeId(gr)),
                Desc::ValueGrade => {}
                Desc::OutputGrade => {
                    return Err(TypeErrorKind::TyMismatch {
                        expected: Ty::unit(),
                        actual: self.quote_ty(TyId(ty_root)),
                    });
                }
                _ => unreachable!("non-grade slot in grade_watchers"),
            }
        }
        Ok(())
    }

    // --- Rank lowering & weak provenance ---

    fn lower(&mut self, start: u32, target_rank: u32, source: Option<&WeakSource>) {
        let mut stack = vec![start];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            let r = self.find(id);
            if !seen.insert(r) {
                continue;
            }
            let slot = self.root_slot(r);
            let is_grade = slot.desc.is_grade();
            let lowered = slot.rank > target_rank;
            let sourced = !is_grade && slot.weak.is_none() && source.is_some();
            if !lowered && !sourced {
                continue;
            }
            let mut updated = slot.clone();
            if lowered {
                updated.rank = target_rank;
            }
            if sourced {
                updated.weak = source.cloned();
            }
            stack.extend(updated.desc.children());
            self.set_slot(r, Slot::Root(updated));
        }
    }

    pub(crate) fn mark_weak(&mut self, ty: TyId, source: &WeakSource) {
        self.lower(ty.0, 0, Some(source));
    }

    fn weak_source_in(&self, start: u32, free_only: bool) -> Option<WeakSource> {
        let mut stack = vec![start];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            let r = self.root(id);
            if !seen.insert(r) {
                continue;
            }
            let slot = self.root_slot(r);
            if (!free_only || slot.desc.is_free_non_grade())
                && let Some(source) = &slot.weak
            {
                return Some(source.clone());
            }
            stack.extend(slot.desc.children().rev());
        }
        None
    }

    pub(crate) fn weak_source_in_ty(&self, ty: TyId) -> Option<WeakSource> {
        self.weak_source_in(ty.0, false)
    }

    pub(crate) fn weak_source_in_comp(&self, comp: CompId) -> Option<WeakSource> {
        self.weak_source_in(comp.0, false)
    }

    pub(crate) fn weak_source_in_row(&self, row: RowId) -> Option<WeakSource> {
        self.weak_source_in(row.0, false)
    }

    pub(crate) fn undecided_source_in_scheme(&self, scheme: SchemeId) -> Option<WeakSource> {
        self.weak_source_in(scheme.0, true)
    }

    // --- Embedding & importing ---

    pub(crate) fn embed_ty(&mut self, ty: &Ty) -> TyId {
        let mut env = EmbedEnv::default();
        self.embed_ty_in(ty, &mut env)
    }

    #[cfg(test)]
    pub(crate) fn embed_comp(&mut self, cty: &CompTy) -> CompId {
        let mut env = EmbedEnv::default();
        self.embed_comp_in(cty, &mut env)
    }

    fn embed_ty_in(&mut self, ty: &Ty, env: &mut EmbedEnv) -> TyId {
        match ty.node() {
            TyNode::Unit => self.unit(),
            TyNode::Bytes => self.bytes(),
            TyNode::Bool => self.bool(),
            TyNode::Int => self.int(),
            TyNode::Float => self.float(),
            TyNode::String => self.string(),
            TyNode::List(a) => {
                let a = self.embed_ty_in(a, env);
                self.list(a)
            }
            TyNode::Map(a) => {
                let a = self.embed_ty_in(a, env);
                self.map(a)
            }
            TyNode::Handle(g, a) => {
                let g = self.embed_grade_in(*g, env);
                let a = self.embed_ty_in(a, env);
                self.handle(g, a)
            }
            TyNode::Record(r) => {
                let r = self.embed_row_in(r, env);
                self.record(r)
            }
            TyNode::Variant(r) => {
                let r = self.embed_row_in(r, env);
                self.variant(r)
            }
            TyNode::Thunk(c) => {
                let c = self.embed_comp_in(c, env);
                self.thunk(c)
            }
            TyNode::Var(v) => *env.tys.entry(*v).or_insert_with(|| self.fresh_ty()),
        }
    }

    fn embed_comp_in(&mut self, cty: &CompTy, env: &mut EmbedEnv) -> CompId {
        match cty.node() {
            CompTyNode::Return(g, a) => {
                let g = self.embed_grade_in(*g, env);
                let a = self.embed_ty_in(a, env);
                self.ret(g, a)
            }
            CompTyNode::Fun(a, b) => {
                let a = self.embed_ty_in(a, env);
                let b = self.embed_comp_in(b, env);
                self.fun(a, b)
            }
            CompTyNode::Var(v) => *env.comps.entry(*v).or_insert_with(|| self.fresh_comp()),
        }
    }

    fn embed_row_in(&mut self, row: &Row, env: &mut EmbedEnv) -> RowId {
        match row.node() {
            RowNode::Empty => self.empty_row(),
            RowNode::Extend(label, ty, rest) => {
                let ty = self.embed_ty_in(ty, env);
                let rest = self.embed_row_in(rest, env);
                self.extend_row(label.clone(), ty, rest)
            }
            RowNode::Var(v) => *env.rows.entry(*v).or_insert_with(|| self.fresh_row()),
        }
    }

    fn embed_grade_in(&mut self, grade: Grade, env: &mut EmbedEnv) -> GradeId {
        match grade {
            Grade::Value => self.value_grade(),
            Grade::Output => self.output_grade(),
            Grade::Var(v) => *env.grades.entry(v).or_insert_with(|| self.fresh_grade()),
        }
    }

    pub(crate) fn import_closed(&mut self, closed: &Closed) -> SchemeId {
        let mut state = ImportEnv::new(closed.nodes.len());
        SchemeId(self.import_node(&closed.nodes, closed.root, &mut state))
    }

    fn import_node(&mut self, nodes: &[Node], id: Id, state: &mut ImportEnv) -> u32 {
        if let Some(slot) = state.node_map[id] {
            return slot;
        }
        match &nodes[id].shape {
            Shape::Free { var, kind, weak } => {
                let slot = *state.ty_vars.entry(*var).or_insert_with(|| {
                    self.alloc_raw(
                        if *weak { 0 } else { GENERIC },
                        weak.then_some(WeakSource::Residual),
                        None,
                        Desc::FreeTy {
                            kind: *kind,
                            witness: None,
                        },
                    )
                });
                state.node_map[id] = Some(slot);
                slot
            }
            Shape::FreeComp { var, weak } => {
                let slot = *state.comp_vars.entry(*var).or_insert_with(|| {
                    self.alloc_raw(
                        if *weak { 0 } else { GENERIC },
                        weak.then_some(WeakSource::Residual),
                        None,
                        Desc::FreeComp,
                    )
                });
                state.node_map[id] = Some(slot);
                slot
            }
            shape => {
                // Insert placeholder before recursing so cycles close on `slot`.
                let slot = self.alloc_raw(GENERIC, None, None, Desc::Unit);
                state.node_map[id] = Some(slot);
                let desc = match shape {
                    Shape::Unit => Desc::Unit,
                    Shape::Bytes => Desc::Bytes,
                    Shape::Bool => Desc::Bool,
                    Shape::Int => Desc::Int,
                    Shape::Float => Desc::Float,
                    Shape::String => Desc::String,
                    Shape::List(a) => Desc::List(TyId(self.import_node(nodes, *a, state))),
                    Shape::Map(a) => Desc::Map(TyId(self.import_node(nodes, *a, state))),
                    Shape::Handle(g, a) => Desc::Handle(
                        self.import_grade(*g, state),
                        TyId(self.import_node(nodes, *a, state)),
                    ),
                    Shape::Record(fields) => {
                        Desc::Record(self.import_fields(nodes, fields, false, state))
                    }
                    Shape::Variant(fields) => {
                        Desc::Variant(self.import_fields(nodes, fields, true, state))
                    }
                    Shape::Thunk(c) => Desc::Thunk(CompId(self.import_node(nodes, *c, state))),
                    Shape::Return(g, a) => Desc::Return(
                        self.import_grade(*g, state),
                        TyId(self.import_node(nodes, *a, state)),
                    ),
                    Shape::Fun(a, b) => Desc::Fun(
                        TyId(self.import_node(nodes, *a, state)),
                        CompId(self.import_node(nodes, *b, state)),
                    ),
                    Shape::Free { .. } | Shape::FreeComp { .. } => unreachable!(),
                };
                self.slots[slot as usize] = Slot::Root(Root {
                    rank: GENERIC,
                    weak: None,
                    witness: None,
                    desc,
                });
                slot
            }
        }
    }

    fn import_grade(&mut self, grade: GradeShape, state: &mut ImportEnv) -> GradeId {
        match grade {
            GradeShape::Value => GradeId(self.alloc_raw(GENERIC, None, None, Desc::ValueGrade)),
            GradeShape::Output => GradeId(self.alloc_raw(GENERIC, None, None, Desc::OutputGrade)),
            GradeShape::Free(v) => *state
                .grade_vars
                .entry(v)
                .or_insert_with(|| GradeId(self.alloc_raw(GENERIC, None, None, Desc::FreeGrade))),
        }
    }

    fn import_fields(
        &mut self,
        nodes: &[Node],
        fields: &Fields,
        is_variant: bool,
        state: &mut ImportEnv,
    ) -> RowId {
        let tail = match fields.tail {
            Tail::Closed => RowId(self.alloc_raw(GENERIC, None, None, Desc::EmptyRow)),
            Tail::Open { var, deep, weak } => *state.row_vars.entry(var).or_insert_with(|| {
                RowId(self.alloc_raw(
                    if weak { 0 } else { GENERIC },
                    weak.then_some(WeakSource::Residual),
                    None,
                    Desc::FreeRow {
                        deep,
                        witness: None,
                    },
                ))
            }),
        };
        fields.labels.iter().rev().fold(tail, |rest, (name, id)| {
            let label = if is_variant {
                Label::Case(name.clone())
            } else {
                Label::Field(name.clone())
            };
            let ty = TyId(self.import_node(nodes, *id, state));
            RowId(self.alloc_raw(GENERIC, None, None, Desc::ExtendRow(label, ty, rest)))
        })
    }

    // --- Generalize & instantiate ---

    pub(crate) fn monomorphic(&self, ty: TyId) -> SchemeId {
        let r = self.root(ty.0);
        debug_assert!(
            self.root_slot(r).rank <= self.rank,
            "monomorphic scheme cannot wrap a deeper region's node"
        );
        SchemeId(r)
    }

    pub(crate) fn generalize(&mut self, root: TyId) -> SchemeId {
        let r = self.find(root.0);
        let mut stack = vec![r];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            let cur = self.find(id);
            if !seen.insert(cur) {
                continue;
            }
            let rank = self.root_slot(cur).rank;
            if rank <= self.rank {
                continue;
            }
            if rank != GENERIC {
                let mut updated = self.root_slot(cur).clone();
                updated.rank = GENERIC;
                self.slots[cur as usize] = Slot::Root(updated);
            }
            stack.extend(self.root_slot(cur).desc.children());
        }
        SchemeId(r)
    }

    pub(crate) fn instantiate(&mut self, scheme: SchemeId) -> TyId {
        let mut copies = HashMap::new();
        let mut producers = Vec::new();
        let out = self.inst_slot(scheme.0, &mut copies, &mut producers);
        for (g, a) in producers {
            self.register_producer(g, a);
        }
        TyId(out)
    }

    fn inst_slot(
        &mut self,
        id: u32,
        copies: &mut HashMap<u32, u32>,
        producers: &mut Vec<(GradeId, TyId)>,
    ) -> u32 {
        let r = self.find(id);
        if let Some(&copy) = copies.get(&r) {
            return copy;
        }
        if self.root_slot(r).rank != GENERIC {
            return r;
        }
        let desc = self.root_slot(r).desc.clone();
        // Placeholder inserted before recursing so cycles in GENERIC graphs close cleanly.
        let copy = self.alloc_raw(self.rank, None, None, Desc::Unit);
        copies.insert(r, copy);
        let new_desc = match desc {
            Desc::FreeTy { kind, .. } => Desc::FreeTy {
                kind,
                witness: if kind == Kind::Any { None } else { self.at },
            },
            Desc::FreeRow { deep, .. } => Desc::FreeRow {
                deep,
                witness: if deep { self.at } else { None },
            },
            Desc::Unit
            | Desc::Bool
            | Desc::Int
            | Desc::Float
            | Desc::String
            | Desc::Bytes
            | Desc::FreeComp
            | Desc::EmptyRow
            | Desc::FreeGrade
            | Desc::ValueGrade
            | Desc::OutputGrade => desc,
            Desc::List(a) => Desc::List(TyId(self.inst_slot(a.0, copies, producers))),
            Desc::Map(a) => Desc::Map(TyId(self.inst_slot(a.0, copies, producers))),
            Desc::Handle(g, a) => {
                let ng = GradeId(self.inst_slot(g.0, copies, producers));
                let na = TyId(self.inst_slot(a.0, copies, producers));
                producers.push((ng, na));
                Desc::Handle(ng, na)
            }
            Desc::Record(row) => Desc::Record(RowId(self.inst_slot(row.0, copies, producers))),
            Desc::Variant(row) => Desc::Variant(RowId(self.inst_slot(row.0, copies, producers))),
            Desc::Thunk(c) => Desc::Thunk(CompId(self.inst_slot(c.0, copies, producers))),
            Desc::Return(g, a) => {
                let ng = GradeId(self.inst_slot(g.0, copies, producers));
                let na = TyId(self.inst_slot(a.0, copies, producers));
                producers.push((ng, na));
                Desc::Return(ng, na)
            }
            Desc::Fun(a, b) => {
                let na = TyId(self.inst_slot(a.0, copies, producers));
                let nb = CompId(self.inst_slot(b.0, copies, producers));
                Desc::Fun(na, nb)
            }
            Desc::ExtendRow(l, a, rest) => {
                let na = TyId(self.inst_slot(a.0, copies, producers));
                let nr = RowId(self.inst_slot(rest.0, copies, producers));
                Desc::ExtendRow(l, na, nr)
            }
        };
        self.slots[copy as usize] = Slot::Root(Root {
            rank: self.rank,
            weak: None,
            witness: None,
            desc: new_desc,
        });
        copy
    }

    // --- Unification ---

    pub(crate) fn unify_ty(&mut self, a: TyId, b: TyId) -> Result<(), TypeErrorKind> {
        self.transactional(|u| u.unify_ty_inner(a, b, 0))
    }

    pub(crate) fn unify_comp(&mut self, a: CompId, b: CompId) -> Result<(), TypeErrorKind> {
        self.transactional(|u| u.unify_comp_inner(a, b, 0))
    }

    pub(crate) fn unify_row(&mut self, a: RowId, b: RowId) -> Result<(), TypeErrorKind> {
        self.transactional(|u| u.unify_row_inner(a, b, 0))
    }

    fn merge_roots(&mut self, absorbed: u32, survivor: u32) {
        let a = self.root_slot(absorbed).clone();
        let mut b = self.root_slot(survivor).clone();
        b.rank = b.rank.min(a.rank);
        if b.weak.is_none() {
            b.weak = a.weak;
        }
        if b.witness.is_none() {
            b.witness = a.witness;
        }
        self.set_slot(absorbed, Slot::Link(survivor));
        self.set_slot(survivor, Slot::Root(b));
    }

    fn unify_ty_inner(&mut self, a: TyId, b: TyId, depth: u32) -> Result<(), TypeErrorKind> {
        let (ra, rb) = (self.find(a.0), self.find(b.0));
        if ra == rb {
            return Ok(());
        }
        let desc_a = self.root_slot(ra).desc.clone();
        let desc_b = self.root_slot(rb).desc.clone();
        match (desc_a, desc_b) {
            (
                Desc::FreeTy {
                    kind: ka,
                    witness: wa,
                },
                Desc::FreeTy {
                    kind: kb,
                    witness: wb,
                },
            ) => {
                let sa = self.root_slot(ra).clone();
                let sb = self.root_slot(rb).clone();
                let (kind, witness) = meet_kind((ka, wa), (kb, wb));
                let next = Root {
                    rank: sa.rank.min(sb.rank),
                    weak: sa.weak.or(sb.weak),
                    witness: None,
                    desc: Desc::FreeTy { kind, witness },
                };
                self.set_slot(rb, Slot::Link(ra));
                self.set_slot(ra, Slot::Root(next));
                for g in self.take_watches(rb) {
                    self.push_watch(ra, g);
                }
                if !kind.admits(Head::Unit) {
                    self.fire_grade_watches(ra)?;
                }
                Ok(())
            }
            (Desc::FreeTy { .. }, _) => self.bind_ty(ra, rb, depth),
            (_, Desc::FreeTy { .. }) => self.bind_ty(rb, ra, depth),
            (desc_a, desc_b) => {
                let depth = deeper(depth)?;
                match (desc_a, desc_b) {
                    (Desc::Unit, Desc::Unit)
                    | (Desc::Bool, Desc::Bool)
                    | (Desc::Int, Desc::Int)
                    | (Desc::Float, Desc::Float)
                    | (Desc::String, Desc::String)
                    | (Desc::Bytes, Desc::Bytes) => {
                        self.merge_roots(rb, ra);
                        Ok(())
                    }
                    (Desc::List(a1), Desc::List(b1)) | (Desc::Map(a1), Desc::Map(b1)) => {
                        self.merge_roots(rb, ra);
                        self.unify_ty_inner(a1, b1, depth)
                    }
                    (Desc::Handle(ga, ta), Desc::Handle(gb, tb)) => self
                        .unify_producers(ra, rb, (ga, ta), (gb, tb), depth)
                        .map_err(|err| {
                            err.unwrap_or_else(|| TypeErrorKind::TyMismatch {
                                expected: Ty::handle(self.quote_grade(ga), self.quote_ty(ta)),
                                actual: Ty::handle(self.quote_grade(gb), self.quote_ty(tb)),
                            })
                        }),
                    (Desc::Record(r1), Desc::Record(r2))
                    | (Desc::Variant(r1), Desc::Variant(r2)) => {
                        self.merge_roots(rb, ra);
                        self.unify_row_inner(r1, r2, depth)
                    }
                    (Desc::Thunk(c1), Desc::Thunk(c2)) => {
                        self.merge_roots(rb, ra);
                        self.unify_comp_inner(c1, c2, depth)
                    }
                    (
                        Desc::Unit
                        | Desc::Bool
                        | Desc::Int
                        | Desc::Float
                        | Desc::String
                        | Desc::Bytes
                        | Desc::List(_)
                        | Desc::Map(_)
                        | Desc::Handle(..)
                        | Desc::Record(_)
                        | Desc::Variant(_)
                        | Desc::Thunk(_),
                        _,
                    ) => Err(TypeErrorKind::TyMismatch {
                        expected: self.quote_ty(TyId(ra)),
                        actual: self.quote_ty(TyId(rb)),
                    }),
                    _ => unreachable!("non-value slot in unify_ty"),
                }
            }
        }
    }

    fn bind_ty(&mut self, free: u32, structure: u32, depth: u32) -> Result<(), TypeErrorKind> {
        self.refuse_data_free_cycle(free, structure)?;
        self.check_depth(structure, depth)?;
        self.admit(free, structure)?;
        let free_slot = self.root_slot(free).clone();
        let mut struct_slot = self.root_slot(structure).clone();
        let new_rank = free_slot.rank.min(struct_slot.rank);
        let new_weak = free_slot.weak.or_else(|| struct_slot.weak.clone());
        struct_slot.witness = struct_slot.witness.or(self.at);
        self.set_slot(free, Slot::Link(structure));
        self.set_slot(structure, Slot::Root(struct_slot));
        self.lower(structure, new_rank, new_weak.as_ref());
        if self.excludes_unit(TyId(structure)) {
            self.fire_grade_watches(free)?;
        } else {
            let _ = self.take_watches(free);
        }
        Ok(())
    }

    fn unify_comp_inner(&mut self, a: CompId, b: CompId, depth: u32) -> Result<(), TypeErrorKind> {
        let (ra, rb) = (self.find(a.0), self.find(b.0));
        if ra == rb {
            return Ok(());
        }
        let desc_a = self.root_slot(ra).desc.clone();
        let desc_b = self.root_slot(rb).desc.clone();
        match (desc_a, desc_b) {
            (Desc::FreeComp, Desc::FreeComp) => {
                self.merge_roots(rb, ra);
                Ok(())
            }
            (Desc::FreeComp, _) => self.bind_comp(ra, rb, depth),
            (_, Desc::FreeComp) => self.bind_comp(rb, ra, depth),
            (Desc::Return(ga, ta), Desc::Return(gb, tb)) => {
                let depth = deeper(depth)?;
                self.unify_producers(ra, rb, (ga, ta), (gb, tb), depth)
                    .map_err(|err| match err {
                        Some(
                            err @ (TypeErrorKind::TypeTooDeep
                            | TypeErrorKind::CyclicType { .. }
                            | TypeErrorKind::KindMismatch { .. }),
                        ) => err,
                        _ => TypeErrorKind::CompTyMismatch {
                            expected: CompTy::ret(self.quote_grade(ga), self.quote_ty(ta)),
                            actual: CompTy::ret(self.quote_grade(gb), self.quote_ty(tb)),
                        },
                    })
            }
            (Desc::Fun(a1, b1), Desc::Fun(a2, b2)) => {
                let param_depth = deeper(depth)?;
                self.merge_roots(rb, ra);
                self.unify_ty_inner(a1, a2, param_depth)?;
                // Curried arrow tails are width, matching `dag_height`.
                self.unify_comp_inner(b1, b2, depth)
            }
            (Desc::Return(..), Desc::Fun(..)) | (Desc::Fun(..), Desc::Return(..)) => {
                let _ = deeper(depth)?;
                Err(TypeErrorKind::CompTyMismatch {
                    expected: self.quote_comp(CompId(ra)),
                    actual: self.quote_comp(CompId(rb)),
                })
            }
            _ => unreachable!("non-comp slot in unify_comp"),
        }
    }

    fn bind_comp(&mut self, free: u32, structure: u32, depth: u32) -> Result<(), TypeErrorKind> {
        self.refuse_data_free_cycle(free, structure)?;
        self.check_depth(structure, depth)?;
        let free_slot = self.root_slot(free).clone();
        let struct_slot = self.root_slot(structure);
        let new_rank = free_slot.rank.min(struct_slot.rank);
        let new_weak = free_slot.weak.or_else(|| struct_slot.weak.clone());
        self.set_slot(free, Slot::Link(structure));
        self.lower(structure, new_rank, new_weak.as_ref());
        Ok(())
    }

    fn unify_producers(
        &mut self,
        ra: u32,
        rb: u32,
        (ga, ta): (GradeId, TyId),
        (gb, tb): (GradeId, TyId),
        depth: u32,
    ) -> Result<(), Option<TypeErrorKind>> {
        self.transactional(|u| {
            if u.producers_clash((ga, ta), (gb, tb)) {
                return Err(None);
            }
            u.merge_roots(rb, ra);
            let unit_var = |u: &Self, t: TyId| {
                matches!(u.root_slot(u.root(t.0)).desc, Desc::FreeTy { .. }) && !u.excludes_unit(t)
            };
            let payload_first =
                unit_var(u, ta) || unit_var(u, tb) || u.excludes_unit(ta) != u.excludes_unit(tb);
            if payload_first {
                u.unify_ty_inner(ta, tb, depth).map_err(Some)?;
                if u.producers_clash((ga, ta), (gb, tb)) {
                    return Err(None);
                }
            }
            u.unify_grade(ga, gb);
            if !payload_first {
                u.unify_ty_inner(ta, tb, depth).map_err(Some)?;
            }
            Ok(())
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
        let (ra, rb) = (self.find(a.0), self.find(b.0));
        if ra == rb {
            return;
        }
        let (da, db) = (
            self.root_slot(ra).desc.clone(),
            self.root_slot(rb).desc.clone(),
        );
        match (da, db) {
            (Desc::FreeGrade, _)
            | (Desc::ValueGrade, Desc::ValueGrade)
            | (Desc::OutputGrade, Desc::OutputGrade) => {
                self.merge_roots(ra, rb);
            }
            (Desc::ValueGrade | Desc::OutputGrade, Desc::FreeGrade) => {
                self.merge_roots(rb, ra);
            }
            _ => unreachable!("clashing or non-grade slots in unify_grade"),
        }
    }

    // --- Validation: cycles, depth, kind & deep-data admission ---

    fn refuse_data_free_cycle(&self, anchor: u32, from: u32) -> Result<(), TypeErrorKind> {
        let mut seen = HashSet::new();
        let mut pending = vec![(from, false, false)];
        while let Some((id, crossed_arg, crossed_wrapper)) = pending.pop() {
            let r = self.root(id);
            if r == anchor {
                let via = match (crossed_arg, crossed_wrapper) {
                    (false, _) => CycleVia::Returns,
                    (true, false) => CycleVia::Applied,
                    (true, true) => CycleVia::Argument,
                };
                return Err(TypeErrorKind::CyclicType { via });
            }
            if !seen.insert((r, crossed_arg, crossed_wrapper)) {
                continue;
            }
            match &self.root_slot(r).desc {
                Desc::Thunk(c) => pending.push((c.0, crossed_arg, crossed_wrapper)),
                Desc::Handle(_, a) | Desc::Return(_, a) => {
                    pending.push((a.0, crossed_arg, true));
                }
                Desc::Fun(arg, res) => {
                    pending.push((res.0, crossed_arg, true));
                    pending.push((arg.0, true, crossed_wrapper || crossed_arg));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn check_depth(&self, root: u32, depth: u32) -> Result<(), TypeErrorKind> {
        let mut state = HeightState {
            limit: MAX_UNIFY_DEPTH.saturating_sub(depth),
            active: HashSet::new(),
            memo: HashMap::new(),
            cycles: 0,
        };
        let _ = self.dag_height(root, 0, &mut state)?;
        Ok(())
    }

    fn dag_height(
        &self,
        id: u32,
        cur_depth: u32,
        state: &mut HeightState,
    ) -> Result<u32, TypeErrorKind> {
        let r = self.root(id);
        if state.active.contains(&r) {
            state.cycles += 1;
            return Ok(0);
        }
        if let Some(&h) = state.memo.get(&r) {
            if cur_depth.saturating_add(h) > state.limit {
                return Err(TypeErrorKind::TypeTooDeep);
            }
            return Ok(h);
        }
        let before = state.cycles;
        let h = match &self.root_slot(r).desc {
            Desc::FreeTy { .. }
            | Desc::Unit
            | Desc::Bool
            | Desc::Int
            | Desc::Float
            | Desc::String
            | Desc::Bytes
            | Desc::FreeComp
            | Desc::EmptyRow
            | Desc::FreeRow { .. }
            | Desc::FreeGrade
            | Desc::ValueGrade
            | Desc::OutputGrade => 0,
            Desc::List(a) | Desc::Map(a) | Desc::Handle(_, a) | Desc::Return(_, a) => {
                self.unary_height(r, a.0, cur_depth, state)?
            }
            Desc::Record(row) | Desc::Variant(row) => {
                self.unary_height(r, row.0, cur_depth, state)?
            }
            Desc::Thunk(c) => self.unary_height(r, c.0, cur_depth, state)?,
            // Row and curried arrow spines are walked iteratively: tails count as width.
            Desc::ExtendRow(..) => {
                let mut max_h = 0u32;
                let mut cur = r;
                while let Desc::ExtendRow(_, ty, rest) = &self.root_slot(cur).desc {
                    if cur_depth >= state.limit {
                        return Err(TypeErrorKind::TypeTooDeep);
                    }
                    let sub = self.dag_height(ty.0, cur_depth + 1, state)?;
                    max_h = max_h.max(1_u32.saturating_add(sub));
                    cur = self.root(rest.0);
                }
                max_h
            }
            Desc::Fun(..) => {
                let mut max_h = 0u32;
                let mut cur = r;
                let mut spine = Vec::new();
                loop {
                    if !state.active.insert(cur) {
                        state.cycles += 1;
                        break;
                    }
                    spine.push(cur);
                    match self.root_slot(cur).desc {
                        Desc::Fun(arg, res) => {
                            if cur_depth >= state.limit {
                                return Err(TypeErrorKind::TypeTooDeep);
                            }
                            let sub = self.dag_height(arg.0, cur_depth + 1, state)?;
                            max_h = max_h.max(1_u32.saturating_add(sub));
                            cur = self.root(res.0);
                        }
                        Desc::Return(_, a) => {
                            if cur_depth >= state.limit {
                                return Err(TypeErrorKind::TypeTooDeep);
                            }
                            let sub = self.dag_height(a.0, cur_depth + 1, state)?;
                            max_h = max_h.max(1_u32.saturating_add(sub));
                            break;
                        }
                        Desc::FreeComp => break,
                        _ => unreachable!("non-comp slot on Fun spine"),
                    }
                }
                for s in spine {
                    state.active.remove(&s);
                }
                max_h
            }
        };
        if state.cycles == before {
            state.memo.insert(r, h);
        }
        Ok(h)
    }

    fn unary_height(
        &self,
        root: u32,
        child: u32,
        cur_depth: u32,
        state: &mut HeightState,
    ) -> Result<u32, TypeErrorKind> {
        if cur_depth >= state.limit {
            return Err(TypeErrorKind::TypeTooDeep);
        }
        state.active.insert(root);
        let sub = self.dag_height(child, cur_depth + 1, state)?;
        state.active.remove(&root);
        Ok(1_u32.saturating_add(sub))
    }

    fn admit(&mut self, free_root: u32, val_root: u32) -> Result<(), TypeErrorKind> {
        let Desc::FreeTy { kind, witness } = self.root_slot(free_root).desc else {
            return Ok(());
        };
        if self
            .root_slot(val_root)
            .desc
            .head()
            .is_some_and(|head| !kind.admits(head))
        {
            return Err(TypeErrorKind::KindMismatch {
                found: self.quote_ty(TyId(val_root)),
                kind,
                witness,
            });
        }
        if kind.is_deep() {
            let mut walk = DataWalk {
                witness,
                seen: HashSet::from([free_root]),
                owed_tys: Vec::new(),
                owed_rows: Vec::new(),
            };
            self.data_ty(val_root, &mut walk)?;
            self.impose_data(walk.owed_tys, walk.owed_rows, witness);
        }
        Ok(())
    }

    fn admit_row(&mut self, row_root: u32, val_root: u32) -> Result<(), TypeErrorKind> {
        let Desc::FreeRow {
            deep: true,
            witness,
        } = self.root_slot(row_root).desc
        else {
            return Ok(());
        };
        let mut walk = DataWalk {
            witness,
            seen: HashSet::new(),
            owed_tys: Vec::new(),
            owed_rows: Vec::new(),
        };
        self.data_row(val_root, &mut walk)?;
        self.impose_data(walk.owed_tys, walk.owed_rows, witness);
        Ok(())
    }

    fn data_ty(&self, id: u32, walk: &mut DataWalk) -> Result<(), TypeErrorKind> {
        let r = self.root(id);
        if !walk.seen.insert(r) {
            return Ok(());
        }
        match self.root_slot(r).desc {
            Desc::FreeTy { .. } => {
                walk.owed_tys.push(r);
                Ok(())
            }
            Desc::Unit | Desc::Bool | Desc::Int | Desc::Float | Desc::String | Desc::Bytes => {
                Ok(())
            }
            Desc::List(a) | Desc::Map(a) => self.data_ty(a.0, walk),
            Desc::Record(row) | Desc::Variant(row) => self.data_row(row.0, walk),
            Desc::Thunk(_) | Desc::Handle(..) => Err(TypeErrorKind::KindMismatch {
                found: self.quote_ty(TyId(r)),
                kind: Kind::Data,
                witness: walk.witness,
            }),
            _ => unreachable!("non-value slot in data_ty"),
        }
    }

    fn data_row(&self, id: u32, walk: &mut DataWalk) -> Result<(), TypeErrorKind> {
        let mut cur = self.root(id);
        loop {
            if !walk.seen.insert(cur) {
                return Ok(());
            }
            match &self.root_slot(cur).desc {
                Desc::EmptyRow => return Ok(()),
                Desc::FreeRow { .. } => {
                    walk.owed_rows.push(cur);
                    return Ok(());
                }
                Desc::ExtendRow(_, ty, rest) => {
                    self.data_ty(ty.0, walk)?;
                    cur = self.root(rest.0);
                }
                _ => unreachable!("non-row slot in data_row"),
            }
        }
    }

    fn impose_data(&mut self, owed_tys: Vec<u32>, owed_rows: Vec<u32>, witness: Option<Span>) {
        for ty in owed_tys {
            let r = self.find(ty);
            if let Desc::FreeTy {
                kind: current,
                witness: cur_w,
            } = self.root_slot(r).desc
            {
                let (kind, w) = meet_kind((current, cur_w), (Kind::Data, witness));
                if kind != current {
                    let mut updated = self.root_slot(r).clone();
                    updated.desc = Desc::FreeTy { kind, witness: w };
                    self.set_slot(r, Slot::Root(updated));
                }
            }
        }
        for row in owed_rows {
            let r = self.find(row);
            if let Desc::FreeRow { deep: false, .. } = self.root_slot(r).desc {
                let mut updated = self.root_slot(r).clone();
                updated.desc = Desc::FreeRow {
                    deep: true,
                    witness,
                };
                self.set_slot(r, Slot::Root(updated));
            }
        }
    }

    // --- Scoped-label row unification (Leijen, one pass) ---

    fn row_spine(&self, start: u32) -> (Vec<(u32, Label, TyId)>, Option<u32>) {
        let mut links = Vec::new();
        let mut cur = self.root(start);
        loop {
            match &self.root_slot(cur).desc {
                Desc::ExtendRow(label, ty, rest) => {
                    links.push((cur, label.clone(), *ty));
                    cur = self.root(rest.0);
                }
                Desc::FreeRow { .. } => return (links, Some(cur)),
                Desc::EmptyRow => return (links, None),
                _ => unreachable!("non-row slot in row_spine"),
            }
        }
    }

    fn row_occurs(&self, target: u32, mut cur: u32) -> bool {
        loop {
            cur = self.root(cur);
            if cur == target {
                return true;
            }
            match &self.root_slot(cur).desc {
                Desc::ExtendRow(_, _, rest) => cur = rest.0,
                Desc::EmptyRow | Desc::FreeRow { .. } => return false,
                _ => unreachable!("non-row slot in row_occurs"),
            }
        }
    }

    fn unify_row_inner(&mut self, a: RowId, b: RowId, depth: u32) -> Result<(), TypeErrorKind> {
        let (ra, rb) = (self.find(a.0), self.find(b.0));
        if ra == rb {
            return Ok(());
        }
        let min_rank = self.root_slot(ra).rank.min(self.root_slot(rb).rank);
        let weak = self
            .root_slot(ra)
            .weak
            .clone()
            .or_else(|| self.root_slot(rb).weak.clone());
        self.lower(ra, min_rank, weak.as_ref());
        self.lower(rb, min_rank, weak.as_ref());

        let (links_a, tail_a) = self.row_spine(ra);
        let (links_b, tail_b) = self.row_spine(rb);

        let mut labels = links_a.iter().chain(&links_b);
        if let Some((_, first_l, first_ty)) = labels.next()
            && let Some((_, other_l, other_ty)) = labels
                .find(|(_, l, _)| std::mem::discriminant(l) != std::mem::discriminant(first_l))
        {
            return Err(TypeErrorKind::TyMismatch {
                expected: self.lone(first_l, *first_ty),
                actual: self.lone(other_l, *other_ty),
            });
        }

        let (paired, left, right) = align(&links_a, &links_b);
        if tail_a.is_none()
            && let Some(&j) = right.first()
        {
            return Err(TypeErrorKind::RowExtraField {
                label: links_b[j].1.clone(),
                known: links_a.iter().map(|(_, l, _)| l.to_string()).collect(),
            });
        }
        if tail_b.is_none()
            && let Some(&i) = left.first()
        {
            return Err(TypeErrorKind::RowMissingField {
                label: links_a[i].1.to_string(),
            });
        }
        if tail_a.is_some() && tail_a == tail_b && !(left.is_empty() && right.is_empty()) {
            return Err(TypeErrorKind::RecursiveRow);
        }

        if tail_a.is_some() || tail_b.is_some() {
            let rest = match (tail_a, tail_b) {
                (Some(_), Some(v)) if left.is_empty() => RowId(v),
                (Some(v), Some(_)) if right.is_empty() => RowId(v),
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
        links: &[(u32, Label, TyId)],
        tail: Option<u32>,
        picks: &[usize],
        rest: RowId,
    ) -> RowId {
        let start = links.len() - picks.len();
        let rest_root = self.root(rest.0);
        let rest_matches_tail = match tail {
            Some(t) => rest_root == t,
            None => matches!(self.root_slot(rest_root).desc, Desc::EmptyRow),
        };
        if rest_matches_tail && picks.first().is_none_or(|&k| k == start) {
            return links.get(start).map_or(rest, |&(id, _, _)| RowId(id));
        }
        picks.iter().rev().fold(rest, |acc, &k| {
            let (_, label, ty) = &links[k];
            self.extend_row(label.clone(), *ty, acc)
        })
    }

    fn lone(&self, label: &Label, ty: TyId) -> Ty {
        let row = Row::extend(label.clone(), self.quote_ty(ty), Row::empty());
        match label {
            Label::Field(_) => Ty::record(row),
            Label::Case(_) => Ty::variant(row),
        }
    }

    fn equate_tail(&mut self, tail: u32, row: RowId, depth: u32) -> Result<(), TypeErrorKind> {
        let va = self.find(tail);
        let rb = self.find(row.0);
        if va == rb {
            return Ok(());
        }
        if let Desc::FreeRow {
            deep: deep_b,
            witness: wb,
        } = self.root_slot(rb).desc
        {
            let sa = self.root_slot(va).clone();
            let sb = self.root_slot(rb).clone();
            let Desc::FreeRow {
                deep: deep_a,
                witness: wa,
            } = sa.desc
            else {
                unreachable!("non-free tail in equate_tail");
            };
            let witness = match (deep_a, deep_b) {
                (true, true) => wb.or(wa),
                (true, false) => wa,
                (false, true) => wb,
                (false, false) => None,
            };
            let next = Root {
                rank: sa.rank.min(sb.rank),
                weak: sa.weak.or(sb.weak),
                witness: None,
                desc: Desc::FreeRow {
                    deep: deep_a || deep_b,
                    witness,
                },
            };
            self.set_slot(va, Slot::Link(rb));
            self.set_slot(rb, Slot::Root(next));
            return Ok(());
        }
        if self.row_occurs(va, rb) {
            return Err(TypeErrorKind::RecursiveRow);
        }
        self.check_depth(rb, depth)?;
        self.admit_row(va, rb)?;
        let sa = self.root_slot(va).clone();
        let sb = self.root_slot(rb);
        let new_rank = sa.rank.min(sb.rank);
        let new_weak = sa.weak.or_else(|| sb.weak.clone());
        self.set_slot(va, Slot::Link(rb));
        self.lower(rb, new_rank, new_weak.as_ref());
        Ok(())
    }

    // --- Quoting (for diagnostics) ---

    pub(crate) fn quote_ty(&self, id: TyId) -> Ty {
        self.quote_ty_in(id, &mut QuoteState::default())
    }

    pub(crate) fn quote_comp(&self, id: CompId) -> CompTy {
        self.quote_comp_in(id, &mut QuoteState::default())
    }

    pub(crate) fn quote_row(&self, id: RowId) -> Row {
        self.quote_row_in(id, &mut QuoteState::default())
    }

    fn quote_grade(&self, id: GradeId) -> Grade {
        match self.inspect_grade(id) {
            GradeHead::Value => Grade::Value,
            GradeHead::Output => Grade::Output,
            GradeHead::Free(g) => Grade::Var(GradeVar(g.0)),
        }
    }

    fn quote_ty_in(&self, id: TyId, state: &mut QuoteState) -> Ty {
        let r = self.root(id.0);
        if state.active.contains(&r) {
            state.cycles += 1;
            return Ty::var(TyVar(r));
        }
        if let Some(hit) = state.memo_ty.get(&r) {
            return hit.clone();
        }
        let before = state.cycles;
        state.active.insert(r);
        let out = match self.root_slot(r).desc {
            Desc::FreeTy { .. } => Ty::var(TyVar(r)),
            Desc::Unit => Ty::unit(),
            Desc::Bool => Ty::bool(),
            Desc::Int => Ty::int(),
            Desc::Float => Ty::float(),
            Desc::String => Ty::string(),
            Desc::Bytes => Ty::bytes(),
            Desc::List(a) => Ty::list(self.quote_ty_in(a, state)),
            Desc::Map(a) => Ty::map(self.quote_ty_in(a, state)),
            Desc::Handle(g, a) => Ty::handle(self.quote_grade(g), self.quote_ty_in(a, state)),
            Desc::Record(row) => Ty::record(self.quote_row_in(row, state)),
            Desc::Variant(row) => Ty::variant(self.quote_row_in(row, state)),
            Desc::Thunk(c) => Ty::thunk(self.quote_comp_in(c, state)),
            _ => unreachable!("non-value slot in quote_ty"),
        };
        state.active.remove(&r);
        if state.cycles == before {
            state.memo_ty.insert(r, out.clone());
        }
        out
    }

    fn quote_comp_in(&self, id: CompId, state: &mut QuoteState) -> CompTy {
        let r = self.root(id.0);
        if state.active.contains(&r) {
            state.cycles += 1;
            return CompTy::var(CompTyVar(r));
        }
        if let Some(hit) = state.memo_comp.get(&r) {
            return hit.clone();
        }
        let before = state.cycles;
        state.active.insert(r);
        let out = match self.root_slot(r).desc {
            Desc::FreeComp => CompTy::var(CompTyVar(r)),
            Desc::Return(g, a) => CompTy::ret(self.quote_grade(g), self.quote_ty_in(a, state)),
            Desc::Fun(a, b) => {
                CompTy::fun(self.quote_ty_in(a, state), self.quote_comp_in(b, state))
            }
            _ => unreachable!("non-comp slot in quote_comp"),
        };
        state.active.remove(&r);
        if state.cycles == before {
            state.memo_comp.insert(r, out.clone());
        }
        out
    }

    fn quote_row_in(&self, id: RowId, state: &mut QuoteState) -> Row {
        let r = self.root(id.0);
        if let Some(hit) = state.memo_row.get(&r) {
            return hit.clone();
        }
        let before = state.cycles;
        let out = match &self.root_slot(r).desc {
            Desc::EmptyRow => Row::empty(),
            Desc::FreeRow { .. } => Row::var(RowVar(r)),
            Desc::ExtendRow(label, ty, rest) => Row::extend(
                label.clone(),
                self.quote_ty_in(*ty, state),
                self.quote_row_in(*rest, state),
            ),
            _ => unreachable!("non-row slot in quote_row"),
        };
        if state.cycles == before {
            state.memo_row.insert(r, out.clone());
        }
        out
    }

    // --- Snapshotting (Scheme / Closed / Site) ---

    fn snapshot_graph(&self, root: TyId, keep_witness: bool) -> (Arc<[Node]>, Id) {
        let mut build = GraphBuilder {
            u: self,
            keep_witness,
            nodes: Vec::new(),
            map: HashMap::new(),
        };
        let id = build.ty(root);
        (build.nodes.into(), id)
    }

    pub(crate) fn snapshot_scheme(&self, scheme: SchemeId) -> Scheme {
        let (nodes, root) = self.snapshot_graph(TyId(scheme.0), false);
        Scheme::new(nodes, root)
    }

    pub(crate) fn snapshot_closed(&self, scheme: SchemeId) -> Closed {
        Closed::from_checked(self.snapshot_scheme(scheme))
    }

    pub(crate) fn snapshot_site(&self, root: TyId, unit: UnitId) -> Site {
        let (nodes, root) = self.snapshot_graph(root, true);
        Site { nodes, root, unit }
    }
}

fn deeper(depth: u32) -> Result<u32, TypeErrorKind> {
    if depth >= MAX_UNIFY_DEPTH {
        return Err(TypeErrorKind::TypeTooDeep);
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
    a: &[(u32, Label, TyId)],
    b: &[(u32, Label, TyId)],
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
    active: HashSet<u32>,
    memo: HashMap<u32, u32>,
    cycles: usize,
}

struct DataWalk {
    witness: Option<Span>,
    seen: HashSet<u32>,
    owed_tys: Vec<u32>,
    owed_rows: Vec<u32>,
}

#[derive(Default)]
struct EmbedEnv {
    tys: HashMap<TyVar, TyId>,
    comps: HashMap<CompTyVar, CompId>,
    rows: HashMap<RowVar, RowId>,
    grades: HashMap<GradeVar, GradeId>,
}

struct ImportEnv {
    node_map: Vec<Option<u32>>,
    ty_vars: HashMap<u32, u32>,
    comp_vars: HashMap<u32, u32>,
    row_vars: HashMap<u32, RowId>,
    grade_vars: HashMap<u32, GradeId>,
}

impl ImportEnv {
    fn new(len: usize) -> Self {
        Self {
            node_map: vec![None; len],
            ty_vars: HashMap::new(),
            comp_vars: HashMap::new(),
            row_vars: HashMap::new(),
            grade_vars: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct QuoteState {
    active: HashSet<u32>,
    cycles: usize,
    memo_ty: HashMap<u32, Ty>,
    memo_comp: HashMap<u32, CompTy>,
    memo_row: HashMap<u32, Row>,
}

struct GraphBuilder<'a> {
    u: &'a Unifier,
    keep_witness: bool,
    nodes: Vec<Node>,
    map: HashMap<u32, Id>,
}

impl GraphBuilder<'_> {
    fn alloc(&mut self) -> Id {
        self.nodes.push(Node {
            shape: Shape::Unit,
            witness: None,
        });
        self.nodes.len() - 1
    }

    fn grade(&self, g: GradeId) -> GradeShape {
        match self.u.inspect_grade(g) {
            GradeHead::Value => GradeShape::Value,
            GradeHead::Output => GradeShape::Output,
            GradeHead::Free(id) => GradeShape::Free(id.0),
        }
    }

    fn ty(&mut self, ty: TyId) -> Id {
        let r = self.u.root(ty.0);
        if let Some(&id) = self.map.get(&r) {
            return id;
        }
        let id = self.alloc();
        self.map.insert(r, id);
        let slot = self.u.root_slot(r);
        let raw_witness = match slot.desc {
            Desc::FreeTy { witness, .. } => witness,
            _ => slot.witness,
        };
        let witness = self.keep_witness.then_some(raw_witness).flatten();
        let shape = match slot.desc {
            Desc::FreeTy { kind, .. } => Shape::Free {
                var: r,
                kind,
                weak: slot.rank == 0,
            },
            Desc::Unit => Shape::Unit,
            Desc::Bytes => Shape::Bytes,
            Desc::Bool => Shape::Bool,
            Desc::Int => Shape::Int,
            Desc::Float => Shape::Float,
            Desc::String => Shape::String,
            Desc::List(a) => Shape::List(self.ty(a)),
            Desc::Map(a) => Shape::Map(self.ty(a)),
            Desc::Handle(g, a) => Shape::Handle(self.grade(g), self.ty(a)),
            Desc::Record(row) => Shape::Record(self.fields(row)),
            Desc::Variant(row) => Shape::Variant(self.fields(row)),
            Desc::Thunk(c) => Shape::Thunk(self.comp(c)),
            _ => unreachable!("non-value slot in GraphBuilder::ty"),
        };
        self.nodes[id] = Node { shape, witness };
        id
    }

    fn comp(&mut self, comp: CompId) -> Id {
        let r = self.u.root(comp.0);
        if let Some(&id) = self.map.get(&r) {
            return id;
        }
        let id = self.alloc();
        self.map.insert(r, id);
        let slot = self.u.root_slot(r);
        let witness = self.keep_witness.then_some(slot.witness).flatten();
        let shape = match slot.desc {
            Desc::FreeComp => Shape::FreeComp {
                var: r,
                weak: slot.rank == 0,
            },
            Desc::Return(g, a) => Shape::Return(self.grade(g), self.ty(a)),
            Desc::Fun(a, b) => Shape::Fun(self.ty(a), self.comp(b)),
            _ => unreachable!("non-comp slot in GraphBuilder::comp"),
        };
        self.nodes[id] = Node { shape, witness };
        id
    }

    fn fields(&mut self, row: RowId) -> Fields {
        let mut labels = Vec::new();
        let mut cur = self.u.root(row.0);
        let tail = loop {
            let slot = self.u.root_slot(cur);
            match &slot.desc {
                Desc::ExtendRow(label, ty, rest) => {
                    let ty_id = self.ty(*ty);
                    labels.push((label.name().to_owned(), ty_id));
                    cur = self.u.root(rest.0);
                }
                Desc::FreeRow { deep, .. } => {
                    break Tail::Open {
                        var: cur,
                        deep: *deep,
                        weak: slot.rank == 0,
                    };
                }
                Desc::EmptyRow => break Tail::Closed,
                _ => unreachable!("non-row slot in GraphBuilder::fields"),
            }
        };
        Fields { labels, tail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FileId;
    use crate::ty::Var;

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
            u.unify_comp(c, ret),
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
            u.unify_ty(f, th_f),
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
            u.unify_comp(c2, outer),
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
        let slots_before = u.slots.len();
        let watchers_before = u.grade_watchers.clone();

        // Field `a` binds `x = Int` (firing `g = Value`), then field `b` clashes `Int` vs `String`.
        let int = u.int();
        let string = u.string();
        let left = closed_record_id(&mut u, &[("a", x), ("b", x)]);
        let right = closed_record_id(&mut u, &[("a", int), ("b", string)]);
        let slots_setup = u.slots.len();
        let err = u.unify_ty(left, right).unwrap_err();
        assert!(matches!(
            err,
            TypeErrorKind::TyMismatch { expected, actual }
                if expected == Ty::int() && actual == Ty::string()
        ));
        assert_eq!(u.slots.len(), slots_setup);
        assert!(slots_setup > slots_before);
        assert_eq!(u.inspect_ty_head(x), None);
        assert_eq!(u.inspect_comp(ret), CompHead::Return(GradeHead::Free(g), x));
        assert_eq!(u.grade_watchers, watchers_before);

        // Failed Return unification over compound payloads keeps distinct expected/actual.
        let li = u.list(int);
        let ls = u.list(string);
        let c1 = u.pure(li);
        let c2 = u.pure(ls);
        let err = u.unify_comp(c1, c2).unwrap_err();
        assert!(matches!(
            err,
            TypeErrorKind::CompTyMismatch { expected, actual }
                if expected == CompTy::pure(Ty::list(Ty::int()))
                    && actual == CompTy::pure(Ty::list(Ty::string()))
        ));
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
        assert_eq!(u.quote_ty(a), Ty::int());
        assert_eq!(u.quote_ty(b), Ty::string());
        assert_eq!(u.quote_ty(c), Ty::bool());

        // Mixed Field / Case labels refused.
        let empty1 = u.empty_row();
        let empty2 = u.empty_row();
        let f_row = u.extend_row(field("a"), int, empty1);
        let c_row = u.extend_row(case("a"), int, empty2);
        assert!(matches!(
            u.unify_row(f_row, c_row),
            Err(TypeErrorKind::TyMismatch { .. })
        ));

        // Shared tail with leftover refused as RecursiveRow.
        let rho = u.fresh_row();
        let ext = u.extend_row(field("a"), int, rho);
        assert!(matches!(
            u.unify_row(rho, ext),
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
        let Shape::Record(fields) = &site.nodes[site.root].shape else {
            panic!("expected record");
        };
        assert_eq!(fields.labels.len(), 2);
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "a" && *id == site.root)
        );
        assert!(
            fields
                .labels
                .iter()
                .any(|(l, id)| l == "b" && site.nodes[*id].shape == Shape::Bool)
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
        let err = u.unify_ty(elem, thunk).unwrap_err();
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
        let err = u.unify_row(tail, bad_tail).unwrap_err();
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
        let (Desc::Thunk(c1), Desc::Thunk(c2)) = (
            u.root_slot(u.root(i1.0)).desc.clone(),
            u.root_slot(u.root(i2.0)).desc.clone(),
        ) else {
            panic!("expected thunks");
        };
        let (CompHead::Fun(arg1, ret1), CompHead::Fun(arg2, ret2)) =
            (u.inspect_comp(c1), u.inspect_comp(c2))
        else {
            panic!("expected funs");
        };
        assert_ne!(u.root(arg1.0), u.root(arg2.0));
        let (CompHead::Return(_, res1), CompHead::Return(_, res2)) =
            (u.inspect_comp(ret1), u.inspect_comp(ret2))
        else {
            panic!("expected returns");
        };
        assert_eq!(u.root(res1.0), u.root(res2.0));
        assert_eq!(u.root(res1.0), u.root(weak.0));

        // Snapshot to Closed, import into a fresh Unifier, and verify weak vs quantified.
        let closed = u.snapshot_closed(generalized);
        assert_eq!(closed.weak(), vec![Var::Ty(TyVar(u.root(weak.0)))]);
        assert!(closed.delays_weak());

        let mut next = Unifier::new();
        next.enter();
        let imported = next.import_closed(&closed);
        assert_eq!(
            next.undecided_source_in_scheme(imported),
            Some(WeakSource::Residual)
        );
        let a = next.instantiate(imported);
        let b = next.instantiate(imported);
        // Fixing the shared weak return in `a` fixes it in `b` too.
        let Desc::Thunk(ca) = next.root_slot(next.root(a.0)).desc else {
            panic!("thunk")
        };
        let Desc::Thunk(cb) = next.root_slot(next.root(b.0)).desc else {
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
        assert_eq!(next.quote_ty(wb), Ty::int());
        assert_eq!(next.undecided_source_in_scheme(imported), None);
        assert_eq!(
            next.weak_source_in(imported.0, false),
            Some(WeakSource::Residual)
        );

        let mono = next.monomorphic(int);
        let inst = next.instantiate(mono);
        assert_eq!(next.quote_ty(inst), Ty::int());
        assert_eq!(next.snapshot_closed(mono).weak(), []);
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
        let Shape::Record(fields) = &site.nodes[site.root].shape else {
            panic!("record");
        };
        let id_of = |name: &str| fields.labels.iter().find(|(l, _)| l == name).unwrap().1;
        assert_eq!(id_of("k1"), id_of("k2"));
        assert_eq!(site.nodes[id_of("k1")].witness, Some(narrowed));
        assert_eq!(site.nodes[id_of("b1")].witness, Some(fixed1));
        assert_eq!(site.nodes[id_of("b2")].witness, Some(fixed2));

        // 40-level shared DAG snapshots in linear node count.
        let base = u.fresh_kinded(Kind::Comparable);
        let dag = (0..40).fold(base, |t, _| closed_record_id(&mut u, &[("a", t), ("b", t)]));
        let dag_site = u.snapshot_site(dag, UnitId::fresh());
        assert_eq!(dag_site.nodes.len(), 41);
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
            u.unify_ty(vd, deep),
            Err(TypeErrorKind::TypeTooDeep)
        ));
        assert_eq!(u.inspect_ty_head(vd), None);
    }
}
