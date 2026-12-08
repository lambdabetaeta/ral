//! The representation boundary: embedding syntactic types, importing type
//! graphs, and snapshotting slots into them for schemes, sites and
//! diagnostics.

use super::{
    CompDesc, CompId, GradeDesc, GradeHead, GradeId, Rank, RowDesc, RowId, SchemeId, Sort, TyId,
    Unifier, ValDesc, WeakSource,
};
use crate::source::Span;
use crate::ty::{
    CompIx, CompShape, CompTy, CompTyNode, Fields, Grade, GradeShape, Graph, Label, Node, Nodes,
    RawGraph, Roots, Row, RowNode, Scheme, Site, Tail, Ty, TyNode, UnitId, ValIx, ValShape,
    on_graph_stack,
};
#[cfg(any(test, feature = "test-util"))]
use crate::ty::{CompTyVar, GradeVar, RowVar, TyVar};
use std::collections::HashMap;
use std::sync::Arc;

/// What a declared type's variables stand for while it is embedded; a
/// variable bound nowhere becomes fresh.
#[derive(Default)]
struct EmbedEnv {
    #[cfg(any(test, feature = "test-util"))]
    ty_vars: HashMap<TyVar, TyId>,
    #[cfg(any(test, feature = "test-util"))]
    comp_vars: HashMap<CompTyVar, CompId>,
    #[cfg(any(test, feature = "test-util"))]
    row_vars: HashMap<RowVar, RowId>,
    #[cfg(any(test, feature = "test-util"))]
    grade_vars: HashMap<GradeVar, GradeId>,
    // Pointer identity stays valid while the root `Ty`/`CompTy` is borrowed.
    tys: HashMap<*const TyNode, TyId>,
    comps: HashMap<*const CompTyNode, CompId>,
    rows: HashMap<*const RowNode, RowId>,
}

/// The slot each node of a graph became; rows and grades have no nodes, so
/// their variables name them.
struct ImportEnv {
    vals: Vec<Option<TyId>>,
    comps: Vec<Option<CompId>>,
    rows: HashMap<u32, RowId>,
    grades: HashMap<u32, GradeId>,
}

impl Unifier {
    // --- Embedding ---

    pub(crate) fn embed_ty(&mut self, ty: &Ty) -> TyId {
        let mut env = EmbedEnv::default();
        self.embed_ty_in(ty, &mut env)
    }

    #[cfg(test)]
    pub(crate) fn embed_comp(&mut self, cty: &CompTy) -> CompId {
        let mut env = EmbedEnv::default();
        self.embed_comp_in(cty, &mut env)
    }

    /// `tys` under one environment, so a variable they share is one slot.
    #[cfg(test)]
    pub(crate) fn embed_tys<const N: usize>(&mut self, tys: [&Ty; N]) -> [TyId; N] {
        let mut env = EmbedEnv::default();
        tys.map(|ty| self.embed_ty_in(ty, &mut env))
    }

    /// `comps` under one environment, so a variable they share is one slot.
    #[cfg(test)]
    pub(crate) fn embed_comps<const N: usize>(&mut self, comps: [&CompTy; N]) -> [CompId; N] {
        let mut env = EmbedEnv::default();
        comps.map(|comp| self.embed_comp_in(comp, &mut env))
    }

    fn embed_ty_in(&mut self, ty: &Ty, env: &mut EmbedEnv) -> TyId {
        match ty.node() {
            #[cfg(any(test, feature = "test-util"))]
            TyNode::Var(v) => return *env.ty_vars.entry(*v).or_insert_with(|| self.fresh_ty()),
            #[cfg(not(any(test, feature = "test-util")))]
            TyNode::Var(_) => unreachable!("production embed_ty only lowers closed types"),
            _ => {}
        }
        let ptr = std::ptr::from_ref(ty.node());
        if let Some(&id) = env.tys.get(&ptr) {
            return id;
        }
        let id = on_graph_stack(|| match ty.node() {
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
            TyNode::Var(_) => unreachable!("variables are embedded above"),
        });
        env.tys.insert(ptr, id);
        id
    }

    fn embed_comp_in(&mut self, mut cty: &CompTy, env: &mut EmbedEnv) -> CompId {
        let mut arrows = Vec::new();
        let end = loop {
            match cty.node() {
                #[cfg(any(test, feature = "test-util"))]
                CompTyNode::Var(v) => {
                    break *env.comp_vars.entry(*v).or_insert_with(|| self.fresh_comp());
                }
                #[cfg(not(any(test, feature = "test-util")))]
                CompTyNode::Var(_) => unreachable!("production embed_ty only lowers closed types"),
                _ => {}
            }
            let ptr = std::ptr::from_ref(cty.node());
            if let Some(&id) = env.comps.get(&ptr) {
                break id;
            }
            match cty.node() {
                CompTyNode::Return(g, a) => {
                    let g = self.embed_grade_in(*g, env);
                    let a = self.embed_ty_in(a, env);
                    let id = self.ret(g, a);
                    env.comps.insert(ptr, id);
                    break id;
                }
                CompTyNode::Fun(domain, rest) => {
                    arrows.push((ptr, self.embed_ty_in(domain, env)));
                    cty = rest;
                }
                CompTyNode::Var(_) => unreachable!("variables are embedded above"),
            }
        };
        arrows.into_iter().rev().fold(end, |rest, (ptr, domain)| {
            let id = self.fun(domain, rest);
            env.comps.insert(ptr, id);
            id
        })
    }

    fn embed_row_in(&mut self, mut row: &Row, env: &mut EmbedEnv) -> RowId {
        let mut fields = Vec::new();
        let tail = loop {
            match row.node() {
                #[cfg(any(test, feature = "test-util"))]
                RowNode::Var(v) => {
                    break *env.row_vars.entry(*v).or_insert_with(|| self.fresh_row());
                }
                #[cfg(not(any(test, feature = "test-util")))]
                RowNode::Var(_) => unreachable!("production embed_ty only lowers closed types"),
                _ => {}
            }
            let ptr = std::ptr::from_ref(row.node());
            if let Some(&id) = env.rows.get(&ptr) {
                break id;
            }
            match row.node() {
                RowNode::Empty => {
                    let id = self.empty_row();
                    env.rows.insert(ptr, id);
                    break id;
                }
                RowNode::Extend(label, ty, rest) => {
                    fields.push((ptr, label.clone(), self.embed_ty_in(ty, env)));
                    row = rest;
                }
                RowNode::Var(_) => unreachable!("variables are embedded above"),
            }
        };
        fields
            .into_iter()
            .rev()
            .fold(tail, |rest, (ptr, label, ty)| {
                let id = self.extend_row(label, ty, rest);
                env.rows.insert(ptr, id);
                id
            })
    }

    #[cfg(any(test, feature = "test-util"))]
    fn embed_grade_in(&mut self, grade: Grade, env: &mut EmbedEnv) -> GradeId {
        match grade {
            Grade::Var(v) => *env
                .grade_vars
                .entry(v)
                .or_insert_with(|| self.fresh_grade()),
            _ => self.embed_closed_grade(grade),
        }
    }

    #[cfg(not(any(test, feature = "test-util")))]
    fn embed_grade_in(&mut self, grade: Grade, _env: &EmbedEnv) -> GradeId {
        self.embed_closed_grade(grade)
    }

    fn embed_closed_grade(&mut self, grade: Grade) -> GradeId {
        match grade {
            Grade::Value => self.value_grade(),
            Grade::Output => self.output_grade(),
            Grade::Var(_) => unreachable!("production embed_ty only lowers closed types"),
        }
    }

    // --- Importing ---

    pub(crate) fn import_scheme(&mut self, scheme: &Scheme) -> SchemeId {
        let mut env = ImportEnv {
            vals: vec![None; scheme.vals().len()],
            comps: vec![None; scheme.comps().len()],
            rows: HashMap::new(),
            grades: HashMap::new(),
        };
        SchemeId(self.import_val(scheme, scheme.root(), &mut env))
    }

    /// Weak variables land at `Weak(Residual)`, quantified ones at `Generic`.
    fn import_var<I: Sort>(&mut self, weak: bool, desc: I::Desc) -> I {
        let rank = if weak {
            Rank::Weak(WeakSource::Residual)
        } else {
            Rank::Generic
        };
        self.alloc_raw(rank, None, desc)
    }

    fn import_val(&mut self, graph: &Nodes, ix: ValIx, env: &mut ImportEnv) -> TyId {
        if let Some(slot) = env.vals[ix.0] {
            return slot;
        }
        // A placeholder before recursing, so cycles close on `slot`.
        let slot = match graph[ix].shape {
            ValShape::Free { kind, weak, .. } => self.import_var(weak, ValDesc::Free { kind }),
            _ => self.alloc_raw(Rank::Generic, None, ValDesc::Unit),
        };
        env.vals[ix.0] = Some(slot);
        on_graph_stack(|| {
            let desc = match &graph[ix].shape {
                ValShape::Free { .. } => return,
                ValShape::Unit => ValDesc::Unit,
                ValShape::Bytes => ValDesc::Bytes,
                ValShape::Bool => ValDesc::Bool,
                ValShape::Int => ValDesc::Int,
                ValShape::Float => ValDesc::Float,
                ValShape::String => ValDesc::String,
                ValShape::List(a) => ValDesc::List(self.import_val(graph, *a, env)),
                ValShape::Map(a) => ValDesc::Map(self.import_val(graph, *a, env)),
                ValShape::Handle(g, a) => {
                    ValDesc::Handle(self.import_grade(*g, env), self.import_val(graph, *a, env))
                }
                ValShape::Record(fields) => {
                    ValDesc::Record(self.import_fields(graph, fields, false, env))
                }
                ValShape::Variant(fields) => {
                    ValDesc::Variant(self.import_fields(graph, fields, true, env))
                }
                ValShape::Thunk(c) => ValDesc::Thunk(self.import_comp(graph, *c, env)),
            };
            self.fill(slot, desc);
        });
        slot
    }

    /// A curried arrow's tail is width, not depth, so the spine is a loop.
    fn import_comp(&mut self, graph: &Nodes, ix: CompIx, env: &mut ImportEnv) -> CompId {
        // Each arrow's slot, reserved so cycles close on it, and its domain.
        let mut arrows = Vec::new();
        let mut at = ix;
        let end = loop {
            if let Some(slot) = env.comps[at.0] {
                break slot;
            }
            let shape = graph[at].shape;
            let slot = match shape {
                CompShape::Free { weak, .. } => self.import_var(weak, CompDesc::Free),
                CompShape::Return(..) | CompShape::Fun(..) => {
                    self.alloc_raw(Rank::Generic, None, CompDesc::Free)
                }
            };
            env.comps[at.0] = Some(slot);
            match shape {
                CompShape::Free { .. } => break slot,
                CompShape::Return(g, a) => {
                    let desc =
                        CompDesc::Return(self.import_grade(g, env), self.import_val(graph, a, env));
                    self.fill(slot, desc);
                    break slot;
                }
                CompShape::Fun(domain, rest) => {
                    arrows.push((slot, domain));
                    at = rest;
                }
            }
        };
        let head = arrows.first().map_or(end, |&(slot, _)| slot);
        arrows.into_iter().rev().fold(end, |rest, (slot, domain)| {
            let domain = self.import_val(graph, domain, env);
            self.fill(slot, CompDesc::Fun(domain, rest));
            slot
        });
        head
    }

    fn import_grade(&mut self, grade: GradeShape, env: &mut ImportEnv) -> GradeId {
        match grade {
            GradeShape::Value => self.alloc_raw(Rank::Generic, None, GradeDesc::Value),
            GradeShape::Output => self.alloc_raw(Rank::Generic, None, GradeDesc::Output),
            GradeShape::Free(var) => *env
                .grades
                .entry(var)
                .or_insert_with(|| self.alloc_raw(Rank::Generic, None, GradeDesc::Free)),
        }
    }

    fn import_fields(
        &mut self,
        graph: &Nodes,
        fields: &Fields,
        is_variant: bool,
        env: &mut ImportEnv,
    ) -> RowId {
        let tail = match fields.tail {
            Tail::Closed => self.alloc_raw(Rank::Generic, None, RowDesc::Empty),
            Tail::Open { var, deep, weak } => *env
                .rows
                .entry(var)
                .or_insert_with(|| self.import_var(weak, RowDesc::Free { deep })),
        };
        fields.labels.iter().rev().fold(tail, |rest, (name, id)| {
            let label = if is_variant {
                Label::Case(name.clone())
            } else {
                Label::Field(name.clone())
            };
            let ty = self.import_val(graph, *id, env);
            self.alloc_raw(Rank::Generic, None, RowDesc::Extend(label, ty, rest))
        })
    }

    // --- Showing (for diagnostics) ---

    /// `tys` frozen together, so a variable they share is one node.
    pub(crate) fn show_tys<const N: usize>(&self, tys: [TyId; N]) -> Graph<[ValIx; N]> {
        self.snapshot(false, |build| tys.map(|ty| build.ty(ty)))
    }

    /// `comps` frozen together, so a variable they share is one node.
    pub(crate) fn show_comps<const N: usize>(&self, comps: [CompId; N]) -> Graph<[CompIx; N]> {
        self.snapshot(false, |build| comps.map(|comp| build.comp(comp)))
    }

    /// A row's labels in spine order, and whether it is open.
    pub(crate) fn row_labels(&self, row: RowId) -> (Vec<Label>, bool) {
        let mut labels = Vec::new();
        let mut cur = row;
        loop {
            match self.desc(cur) {
                RowDesc::Extend(label, _, rest) => {
                    labels.push(label.clone());
                    cur = *rest;
                }
                RowDesc::Free { .. } => return (labels, true),
                RowDesc::Empty => return (labels, false),
            }
        }
    }

    /// `ty` as a diagnostic would print it alone.
    #[cfg(test)]
    pub(crate) fn shown_ty(&self, ty: TyId) -> String {
        let graph = self.show_tys([ty]);
        let [shown] = crate::ty::show(&graph, graph.root().map(crate::ty::Ix::Val));
        shown
    }

    /// `comp` as a diagnostic would print it alone.
    #[cfg(test)]
    pub(crate) fn shown_comp(&self, comp: CompId) -> String {
        let graph = self.show_comps([comp]);
        let [shown] = crate::ty::show(&graph, graph.root().map(crate::ty::Ix::Comp));
        shown
    }

    // --- Snapshotting (Scheme / Site) ---

    fn snapshot<R: Roots>(
        &self,
        keep_witness: bool,
        enter: impl FnOnce(&mut GraphBuilder<'_>) -> R,
    ) -> Graph<R> {
        let mut build = GraphBuilder {
            u: self,
            keep_witness,
            vals: Vec::new(),
            comps: Vec::new(),
            val_map: HashMap::new(),
            comp_map: HashMap::new(),
        };
        let root = enter(&mut build);
        let filled = "every reserved node is filled after its children";
        let raw = RawGraph {
            vals: build
                .vals
                .into_iter()
                .map(|node| node.expect(filled))
                .collect(),
            comps: build
                .comps
                .into_iter()
                .map(|node| node.expect(filled))
                .collect(),
            root,
        };
        Graph::new(raw).expect("the unifier keeps its types guarded and each variable one class")
    }

    pub(crate) fn snapshot_scheme(&self, scheme: SchemeId) -> Arc<Scheme> {
        Arc::new(self.snapshot(false, |build| build.ty(scheme.0)))
    }

    pub(crate) fn snapshot_site(&self, root: TyId, unit: UnitId) -> Site {
        Site {
            graph: self.snapshot(true, |build| build.ty(root)),
            unit,
        }
    }
}

struct GraphBuilder<'a> {
    u: &'a Unifier,
    keep_witness: bool,
    vals: Vec<Option<Node<ValShape>>>,
    comps: Vec<Option<Node<CompShape>>>,
    val_map: HashMap<TyId, ValIx>,
    comp_map: HashMap<CompId, CompIx>,
}

impl GraphBuilder<'_> {
    fn witness<I: Sort>(&self, r: I) -> Option<Span> {
        self.keep_witness
            .then_some(self.u.root_slot(r).witness)
            .flatten()
    }

    fn weak<I: Sort>(&self, r: I) -> bool {
        matches!(self.u.root_slot(r).rank, Rank::Weak(_))
    }

    fn grade(&self, g: GradeId) -> GradeShape {
        match self.u.inspect_grade(g) {
            GradeHead::Value => GradeShape::Value,
            GradeHead::Output => GradeShape::Output,
            GradeHead::Free(id) => GradeShape::Free(id.0),
        }
    }

    fn ty(&mut self, ty: TyId) -> ValIx {
        let r = self.u.root(ty);
        if let Some(&id) = self.val_map.get(&r) {
            return id;
        }
        // Reserved before its children, so cycles close on it.
        let id = ValIx(self.vals.len());
        self.vals.push(None);
        self.val_map.insert(r, id);
        let shape = on_graph_stack(|| match self.u.root_slot(r).desc {
            ValDesc::Free { kind } => ValShape::Free {
                var: r.0,
                kind,
                weak: self.weak(r),
            },
            ValDesc::Unit => ValShape::Unit,
            ValDesc::Bytes => ValShape::Bytes,
            ValDesc::Bool => ValShape::Bool,
            ValDesc::Int => ValShape::Int,
            ValDesc::Float => ValShape::Float,
            ValDesc::String => ValShape::String,
            ValDesc::List(a) => ValShape::List(self.ty(a)),
            ValDesc::Map(a) => ValShape::Map(self.ty(a)),
            ValDesc::Handle(g, a) => ValShape::Handle(self.grade(g), self.ty(a)),
            ValDesc::Record(row) => ValShape::Record(self.fields(row)),
            ValDesc::Variant(row) => ValShape::Variant(self.fields(row)),
            ValDesc::Thunk(c) => ValShape::Thunk(self.comp(c)),
        });
        self.vals[id.0] = Some(Node {
            shape,
            witness: self.witness(r),
        });
        id
    }

    /// A curried arrow's tail is width, so the spine is a loop.
    fn comp(&mut self, comp: CompId) -> CompIx {
        // Each arrow's node, reserved so cycles close on it, its domain and slot.
        let mut arrows = Vec::new();
        let mut at = comp;
        let end = loop {
            let r = self.u.root(at);
            if let Some(&id) = self.comp_map.get(&r) {
                break id;
            }
            let id = CompIx(self.comps.len());
            self.comps.push(None);
            self.comp_map.insert(r, id);
            let shape = match self.u.root_slot(r).desc {
                CompDesc::Free => CompShape::Free {
                    var: r.0,
                    weak: self.weak(r),
                },
                CompDesc::Return(g, a) => CompShape::Return(self.grade(g), self.ty(a)),
                CompDesc::Fun(a, b) => {
                    arrows.push((id, self.ty(a), r));
                    at = b;
                    continue;
                }
            };
            self.comps[id.0] = Some(Node {
                shape,
                witness: self.witness(r),
            });
            break id;
        };
        let head = arrows.first().map_or(end, |&(id, ..)| id);
        arrows.into_iter().rev().fold(end, |rest, (id, domain, r)| {
            self.comps[id.0] = Some(Node {
                shape: CompShape::Fun(domain, rest),
                witness: self.witness(r),
            });
            id
        });
        head
    }

    fn fields(&mut self, row: RowId) -> Fields {
        let mut labels = Vec::new();
        let mut cur = self.u.root(row);
        let tail = loop {
            match &self.u.root_slot(cur).desc {
                RowDesc::Extend(label, ty, rest) => {
                    let ty_id = self.ty(*ty);
                    labels.push((label.name().to_owned(), ty_id));
                    cur = self.u.root(*rest);
                }
                RowDesc::Free { deep } => {
                    break Tail::Open {
                        var: cur.0,
                        deep: *deep,
                        weak: self.weak(cur),
                    };
                }
                RowDesc::Empty => break Tail::Closed,
            }
        };
        Fields { labels, tail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_function_and_a_wide_record_snapshot_import_instantiate_and_show() {
        let mut u = Unifier::new();
        let (int, grade) = (u.int(), u.value_grade());
        let ret = u.ret(grade, int);
        let body = (0..600).fold(ret, |body, _| u.fun(int, body));
        let function = u.thunk(body);
        let empty = u.empty_row();
        let row = (0..600).fold(empty, |rest, i| {
            u.extend_row(Label::Field(format!("f{i}")), int, rest)
        });
        let record = u.record(row);
        for (ty, integers) in [(function, 601), (record, 600)] {
            let bound = u.fresh_ty();
            u.unify_ty(bound, ty).expect("the unifier binds it");
            let site = u.snapshot_site(bound, UnitId::fresh());
            let scheme = u.import_scheme(&site.graph);
            let copy = u.instantiate(scheme);
            assert_eq!(u.shown_ty(copy).matches("Integer").count(), integers);
        }
    }
}
