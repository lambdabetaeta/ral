//! Type schemes: closed or weak-residual type graphs, shared with
//! [`super::Site`].
//!
//! A `Scheme` carries no unifier-local slots or explicit `μ` tables: cycles are
//! direct back-edges in `nodes`, and every free variable records its own kind
//! (or row depth) and whether it is universally quantified (`weak == false`) or
//! a unit-scoped weak residual (`weak == true`).

use super::kind::Kind;
use super::site::{Fields, GradeShape, Id, Node, Shape, Tail, check_graph};
use super::{
    CompTy, CompTyNode, CompTyVar, Grade, GradeVar, Row, RowNode, RowVar, Ty, TyNode, TyVar, Var,
};
use crate::fact::DecodeFailure;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

/// A polymorphic or weak-residual type scheme, stored as a self-contained
/// (possibly cyclic) type graph.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Scheme {
    pub(crate) nodes: Arc<[Node]>,
    pub(crate) root: Id,
}

impl Scheme {
    pub(crate) fn new(nodes: Arc<[Node]>, root: Id) -> Self {
        Self { nodes, root }
    }

    /// How many parameters a block of this scheme takes, read off its outer
    /// thunk's arrow spine.  Stops on a cyclic arrow spine.
    pub(crate) fn arity(&self) -> usize {
        let Shape::Thunk(mut c) = self.nodes[self.root].shape else {
            return 0;
        };
        let mut seen = vec![false; self.nodes.len()];
        let mut count = 0;
        while !std::mem::replace(&mut seen[c], true) {
            let Shape::Fun(_, next) = self.nodes[c].shape else {
                break;
            };
            count += 1;
            c = next;
        }
        count
    }

    /// Collect reachable free variables matching `want_weak` from `start`.
    fn collect_vars(
        &self,
        start: Id,
        want_weak: bool,
        include_comp_and_grade: bool,
        out: &mut BTreeSet<Var>,
    ) {
        let mut pending = vec![start];
        let mut seen = vec![false; self.nodes.len()];
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut seen[id], true) {
                continue;
            }
            match &self.nodes[id].shape {
                Shape::Unit
                | Shape::Bytes
                | Shape::Bool
                | Shape::Int
                | Shape::Float
                | Shape::String => {}
                Shape::Free { var, weak, .. } => {
                    if *weak == want_weak {
                        out.insert(Var::Ty(TyVar(*var)));
                    }
                }
                Shape::FreeComp { var, weak } => {
                    if include_comp_and_grade && *weak == want_weak {
                        out.insert(Var::Comp(CompTyVar(*var)));
                    }
                }
                Shape::List(a) | Shape::Map(a) | Shape::Thunk(a) => pending.push(*a),
                Shape::Handle(grade, a) | Shape::Return(grade, a) => {
                    if include_comp_and_grade
                        && !want_weak
                        && let GradeShape::Free(g) = *grade
                    {
                        out.insert(Var::Grade(GradeVar(g)));
                    }
                    pending.push(*a);
                }
                Shape::Fun(a, b) => {
                    pending.push(*a);
                    pending.push(*b);
                }
                Shape::Record(fields) | Shape::Variant(fields) => {
                    if let Tail::Open { var, weak, .. } = fields.tail
                        && weak == want_weak
                    {
                        out.insert(Var::Row(RowVar(var)));
                    }
                    pending.extend(fields.labels.iter().map(|&(_, child)| child));
                }
            }
        }
    }

    /// The weak residuals reachable from `self.root`, in sort order (`Ty`,
    /// `Comp`, `Row`, each ascending by id).
    pub(crate) fn weak(&self) -> Vec<Var> {
        if !self.nodes.iter().any(|n| n.shape.has_weak_here()) {
            return Vec::new();
        }
        let mut out = BTreeSet::new();
        self.collect_vars(self.root, true, true, &mut out);
        out.into_iter().collect()
    }

    pub(crate) fn has_weak(&self) -> bool {
        !self.weak().is_empty()
    }

    /// Whether a weak variable is reachable beneath a thunk or handle.
    pub(crate) fn delays_weak(&self) -> bool {
        if !self.nodes.iter().any(|n| n.shape.has_weak_here()) {
            return false;
        }
        let mut pending = vec![(self.root, false)];
        let mut seen = vec![[false; 2]; self.nodes.len()];
        while let Some((id, delayed)) = pending.pop() {
            if std::mem::replace(&mut seen[id][usize::from(delayed)], true) {
                continue;
            }
            match &self.nodes[id].shape {
                Shape::List(a) | Shape::Map(a) | Shape::Return(_, a) => {
                    pending.push((*a, delayed));
                }
                Shape::Thunk(a) | Shape::Handle(_, a) => {
                    pending.push((*a, true));
                }
                Shape::Fun(a, b) => {
                    pending.push((*a, delayed));
                    pending.push((*b, delayed));
                }
                Shape::Record(fields) | Shape::Variant(fields) => {
                    if delayed && matches!(fields.tail, Tail::Open { weak: true, .. }) {
                        return true;
                    }
                    pending.extend(fields.labels.iter().map(|&(_, child)| (child, delayed)));
                }
                Shape::Free { weak: true, .. } | Shape::FreeComp { weak: true, .. } if delayed => {
                    return true;
                }
                Shape::Unit
                | Shape::Bytes
                | Shape::Bool
                | Shape::Int
                | Shape::Float
                | Shape::String
                | Shape::Free { .. }
                | Shape::FreeComp { .. } => {}
            }
        }
        false
    }

    /// The `∀`-bound variables reachable from `self.root`, in sort order
    /// (`Ty`, `Comp`, `Row`, `Grade`, each ascending by id).
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn quantified(&self) -> Vec<Var> {
        let mut out = BTreeSet::new();
        self.collect_vars(self.root, false, true, &mut out);
        out.into_iter().collect()
    }

    /// Whether the declared final result is first-order data, including open
    /// variables and cycles. Does not check the outer thunk or its arguments.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn boundary_result_is_data(&self) -> bool {
        fn is_data(nodes: &[Node], id: Id, seen: &mut [bool]) -> bool {
            if std::mem::replace(&mut seen[id], true) {
                return true;
            }
            match &nodes[id].shape {
                Shape::Unit
                | Shape::Bytes
                | Shape::Bool
                | Shape::Int
                | Shape::Float
                | Shape::String => true,
                Shape::List(elem) | Shape::Map(elem) => is_data(nodes, *elem, seen),
                Shape::Record(fields) | Shape::Variant(fields) => {
                    matches!(fields.tail, Tail::Closed | Tail::Open { deep: true, .. })
                        && fields
                            .labels
                            .iter()
                            .all(|&(_, field)| is_data(nodes, field, seen))
                }
                Shape::Free { kind, .. } => *kind <= Kind::Data,
                Shape::Thunk(_)
                | Shape::Handle(..)
                | Shape::Return(..)
                | Shape::Fun(..)
                | Shape::FreeComp { .. } => false,
            }
        }

        let Shape::Thunk(mut c) = self.nodes[self.root].shape else {
            return false;
        };
        let mut seen = vec![false; self.nodes.len()];
        while !std::mem::replace(&mut seen[c], true) {
            match self.nodes[c].shape {
                Shape::Fun(_, rest) => c = rest,
                Shape::Return(_, ret) => {
                    return is_data(&self.nodes, ret, &mut vec![false; self.nodes.len()]);
                }
                _ => return false,
            }
        }
        false
    }

    /// Whether the declared result quantifies a `TyVar` or `RowVar` not
    /// mentioned in any parameter.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn has_result_only_var(&self) -> bool {
        let Shape::Thunk(mut c) = self.nodes[self.root].shape else {
            return false;
        };
        let mut args = BTreeSet::new();
        let mut seen = vec![false; self.nodes.len()];
        let ret = loop {
            if std::mem::replace(&mut seen[c], true) {
                return false;
            }
            match self.nodes[c].shape {
                Shape::Fun(param, rest) => {
                    self.collect_vars(param, false, false, &mut args);
                    c = rest;
                }
                Shape::Return(_, ret) => break ret,
                _ => return false,
            }
        };
        let mut results = BTreeSet::new();
        self.collect_vars(ret, false, false, &mut results);
        !results.is_subset(&args)
    }
}

/// A validated [`Scheme`] whose node indices all lie within `nodes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed(Arc<Scheme>);

impl Closed {
    /// # Errors
    /// `scheme` has a dangling root or child node index.
    pub(crate) fn new(scheme: Arc<Scheme>) -> Result<Self, DecodeFailure> {
        check_graph(&scheme.nodes, scheme.root)?;
        Ok(Self(scheme))
    }

    /// Wrap a scheme built internally; panics if its graph is malformed.
    pub(crate) fn from_checked(scheme: Scheme) -> Self {
        Self::new(Arc::new(scheme)).expect("valid closed scheme")
    }

    /// The scheme as a unit's environment holds it.
    pub(crate) fn scheme(&self) -> &Arc<Scheme> {
        &self.0
    }
}

impl Deref for Closed {
    type Target = Scheme;

    fn deref(&self) -> &Scheme {
        &self.0
    }
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl serde::Serialize for Closed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for Closed {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Arc::new(Scheme::deserialize(deserializer)?))
            .map_err(|err| serde::de::Error::custom(err.describe()))
    }
}

/// A builtin scheme's own binder supply, borrowing no inference session:
/// each binder distinct within its sort, and universally quantified.
#[derive(Debug, Default)]
pub struct Binders {
    tys: BTreeMap<TyVar, Kind>,
    comps: BTreeSet<CompTyVar>,
    rows: BTreeMap<RowVar, bool>,
    grades: BTreeSet<GradeVar>,
}

impl Binders {
    /// Lower `rule`'s finite `Ty` under the binders it drew into a [`Closed`]
    /// scheme.
    ///
    /// # Panics
    /// If the type writes a variable `rule` did not draw here.
    pub(crate) fn close(rule: impl FnOnce(&mut Self) -> Ty) -> Closed {
        let mut binders = Self::default();
        let ty = rule(&mut binders);
        let mut lower = Lower {
            binders: &binders,
            nodes: Vec::new(),
            ty_vars: HashMap::new(),
            comp_vars: HashMap::new(),
            ty_ptrs: HashMap::new(),
            comp_ptrs: HashMap::new(),
        };
        let root = lower.ty(&ty);
        Closed::from_checked(Scheme::new(lower.nodes.into(), root))
    }

    pub fn ty(&mut self, kind: Kind) -> TyVar {
        let v = TyVar(next_id(self.tys.len()));
        self.tys.insert(v, kind);
        v
    }

    pub fn comp(&mut self) -> CompTyVar {
        let v = CompTyVar(next_id(self.comps.len()));
        self.comps.insert(v);
        v
    }

    /// A deep row's every field is `data`.
    pub fn row(&mut self, deep: bool) -> RowVar {
        let v = RowVar(next_id(self.rows.len()));
        self.rows.insert(v, deep);
        v
    }

    pub fn grade(&mut self) -> GradeVar {
        let v = GradeVar(next_id(self.grades.len()));
        self.grades.insert(v);
        v
    }
}

struct Lower<'a> {
    binders: &'a Binders,
    nodes: Vec<Node>,
    ty_vars: HashMap<TyVar, Id>,
    comp_vars: HashMap<CompTyVar, Id>,
    // Pointer identity stays valid for the whole walk because the root `Ty`
    // lives until `Binders::close` finishes, keeping DAG lowering linear.
    ty_ptrs: HashMap<*const TyNode, Id>,
    comp_ptrs: HashMap<*const CompTyNode, Id>,
}

impl Lower<'_> {
    fn push(&mut self, shape: Shape) -> Id {
        let id = self.nodes.len();
        self.nodes.push(Node {
            shape,
            witness: None,
        });
        id
    }

    fn ty(&mut self, ty: &Ty) -> Id {
        if let TyNode::Var(v) = ty.node() {
            if let Some(&id) = self.ty_vars.get(v) {
                return id;
            }
            let &kind = self
                .binders
                .tys
                .get(v)
                .unwrap_or_else(|| panic!("builtin scheme: undrawn type variable {v:?}"));
            let id = self.push(Shape::Free {
                var: v.0,
                kind,
                weak: false,
            });
            self.ty_vars.insert(*v, id);
            return id;
        }
        let ptr = std::ptr::from_ref(ty.node());
        if let Some(&id) = self.ty_ptrs.get(&ptr) {
            return id;
        }
        let id = self.push(Shape::Unit);
        self.ty_ptrs.insert(ptr, id);
        let shape = match ty.node() {
            TyNode::Unit => Shape::Unit,
            TyNode::Bytes => Shape::Bytes,
            TyNode::Bool => Shape::Bool,
            TyNode::Int => Shape::Int,
            TyNode::Float => Shape::Float,
            TyNode::String => Shape::String,
            TyNode::List(a) => Shape::List(self.ty(a)),
            TyNode::Map(a) => Shape::Map(self.ty(a)),
            TyNode::Handle(g, a) => Shape::Handle(self.grade(*g), self.ty(a)),
            TyNode::Record(r) => Shape::Record(self.fields(r)),
            TyNode::Variant(r) => Shape::Variant(self.fields(r)),
            TyNode::Thunk(c) => Shape::Thunk(self.comp(c)),
            TyNode::Var(_) => unreachable!(),
        };
        self.nodes[id].shape = shape;
        id
    }

    fn comp(&mut self, cty: &CompTy) -> Id {
        if let CompTyNode::Var(v) = cty.node() {
            if let Some(&id) = self.comp_vars.get(v) {
                return id;
            }
            assert!(
                self.binders.comps.contains(v),
                "builtin scheme: undrawn computation variable {v:?}"
            );
            let id = self.push(Shape::FreeComp {
                var: v.0,
                weak: false,
            });
            self.comp_vars.insert(*v, id);
            return id;
        }
        let ptr = std::ptr::from_ref(cty.node());
        if let Some(&id) = self.comp_ptrs.get(&ptr) {
            return id;
        }
        let id = self.push(Shape::Unit);
        self.comp_ptrs.insert(ptr, id);
        let shape = match cty.node() {
            CompTyNode::Return(g, a) => Shape::Return(self.grade(*g), self.ty(a)),
            CompTyNode::Fun(a, b) => Shape::Fun(self.ty(a), self.comp(b)),
            CompTyNode::Var(_) => unreachable!(),
        };
        self.nodes[id].shape = shape;
        id
    }

    fn fields(&mut self, mut row: &Row) -> Fields {
        let mut labels = Vec::new();
        let tail = loop {
            match row.node() {
                RowNode::Empty => break Tail::Closed,
                RowNode::Extend(label, ty, rest) => {
                    labels.push((label.name().to_string(), self.ty(ty)));
                    row = rest;
                }
                RowNode::Var(v) => {
                    let &deep =
                        self.binders.rows.get(v).unwrap_or_else(|| {
                            panic!("builtin scheme: undrawn row variable {v:?}")
                        });
                    break Tail::Open {
                        var: v.0,
                        deep,
                        weak: false,
                    };
                }
            }
        };
        Fields { labels, tail }
    }

    fn grade(&self, grade: Grade) -> GradeShape {
        match grade {
            Grade::Value => GradeShape::Value,
            Grade::Output => GradeShape::Output,
            Grade::Var(v) => {
                assert!(
                    self.binders.grades.contains(&v),
                    "builtin scheme: undrawn grade variable {v:?}"
                );
                GradeShape::Free(v.0)
            }
        }
    }
}

/// Binders are drawn in order from zero, so their count is the next id.
fn next_id(drawn: usize) -> u32 {
    u32::try_from(drawn).expect("fewer than 2^32 binders")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::DecodeCause;
    use crate::ty::{Label, Row, closed_record};

    fn node(shape: Shape) -> Node {
        Node {
            shape,
            witness: None,
        }
    }

    fn scheme(nodes: Vec<Shape>, root: Id) -> Scheme {
        Scheme::new(nodes.into_iter().map(node).collect(), root)
    }

    fn result_scheme(mut nodes: Vec<Shape>, result_id: Id) -> Scheme {
        let ret = nodes.len();
        nodes.push(Shape::Return(GradeShape::Value, result_id));
        let thunk = nodes.len();
        nodes.push(Shape::Thunk(ret));
        scheme(nodes, thunk)
    }

    #[test]
    fn boundary_data_check_ignores_arguments_and_unreachable_roles() {
        let scheme = Binders::close(|binders| {
            let any = Ty::var(binders.ty(Kind::Any));
            let shallow = Ty::record(Row::var(binders.row(false)));
            let computation = Ty::thunk(CompTy::var(binders.comp()));
            let _unused = binders.ty(Kind::Any);
            Ty::thunk(CompTy::arrows(
                [any, shallow, computation],
                CompTy::pure(Ty::int()),
            ))
        });
        assert!(scheme.boundary_result_is_data());
    }

    #[test]
    fn boundary_data_check_requires_data_kinds_for_all_result_variables() {
        for (kind, expected) in [
            (Kind::Data, true),
            (Kind::Scalar, true),
            (Kind::Number, true),
            (Kind::Comparable, true),
            (Kind::Any, false),
        ] {
            for weak in [false, true] {
                let s = result_scheme(
                    vec![
                        Shape::Free { var: 0, kind, weak },
                        Shape::List(0),
                        Shape::Map(1),
                    ],
                    2,
                );
                assert_eq!(s.boundary_result_is_data(), expected, "{s:?}");
            }
        }
    }

    #[test]
    fn boundary_data_check_requires_deep_rows_and_checks_their_fields() {
        for deep in [false, true] {
            for weak in [false, true] {
                let fields = || Fields {
                    labels: Vec::new(),
                    tail: Tail::Open { var: 0, deep, weak },
                };
                for shape in [Shape::Record(fields()), Shape::Variant(fields())] {
                    let s = result_scheme(vec![shape], 0);
                    assert_eq!(s.boundary_result_is_data(), deep, "{s:?}");
                }
            }
        }
        for delayed in [
            Ty::thunk(CompTy::pure(Ty::int())),
            Ty::handle(Grade::Value, Ty::int()),
        ] {
            let record = Ty::record(Row::extend(
                Label::Field("value".into()),
                delayed.clone(),
                Row::empty(),
            ));
            let variant = Ty::variant(Row::extend(
                Label::Case("value".into()),
                delayed.clone(),
                Row::empty(),
            ));
            for ty in [
                delayed.clone(),
                Ty::list(delayed.clone()),
                Ty::map(delayed),
                record,
                variant,
            ] {
                let closed = Binders::close(|_| Ty::thunk(CompTy::pure(ty)));
                assert!(!closed.boundary_result_is_data());
            }
        }
    }

    #[test]
    fn boundary_data_check_follows_recursive_results_without_looping() {
        let data_cycle = result_scheme(vec![Shape::List(0)], 0);
        assert!(data_cycle.boundary_result_is_data());

        let handle_cycle = result_scheme(vec![Shape::Handle(GradeShape::Value, 0)], 0);
        assert!(!handle_cycle.boundary_result_is_data());
    }

    #[test]
    fn boundary_data_check_follows_computation_equations_to_a_final_result() {
        let finite = scheme(
            vec![
                Shape::Thunk(1),
                Shape::Fun(2, 3),
                Shape::Int,
                Shape::Return(GradeShape::Value, 4),
                Shape::String,
            ],
            0,
        );
        assert!(finite.boundary_result_is_data());

        let cyclic_fun = scheme(vec![Shape::Thunk(1), Shape::Fun(2, 1), Shape::Int], 0);
        assert!(!cyclic_fun.boundary_result_is_data());
    }

    #[test]
    fn delays_weak_follows_mu_equations_in_each_context() {
        // 0: weak Data var, 1: rec = [item: 0, next: 1], 2: Return(Value, 1), 3: Thunk(2)
        let base = || {
            vec![
                Shape::Free {
                    var: 1,
                    kind: Kind::Data,
                    weak: true,
                },
                Shape::Record(Fields {
                    labels: vec![("item".into(), 0), ("next".into(), 1)],
                    tail: Tail::Closed,
                }),
                Shape::Return(GradeShape::Value, 1),
                Shape::Thunk(2),
            ]
        };
        let mut d_then_f = base();
        d_then_f.push(Shape::Record(Fields {
            labels: vec![("d".into(), 1), ("f".into(), 3)],
            tail: Tail::Closed,
        }));

        let mut f_then_d = base();
        f_then_d.push(Shape::Record(Fields {
            labels: vec![("f".into(), 3), ("d".into(), 1)],
            tail: Tail::Closed,
        }));

        let mut d_only = base();
        d_only.push(Shape::Record(Fields {
            labels: vec![("d".into(), 1)],
            tail: Tail::Closed,
        }));

        let cases = [
            (scheme(base(), 3), true),
            (scheme(d_then_f, 4), true),
            (scheme(f_then_d, 4), true),
            (scheme(d_only, 4), false),
            (scheme(vec![Shape::Int], 0), false),
        ];

        for (s, expected) in cases {
            assert_eq!(s.delays_weak(), expected, "{s}");
        }
    }

    #[test]
    fn delays_weak_checks_arguments_and_payloads_but_not_adjacent_data() {
        let weak_arg = scheme(
            vec![
                Shape::Free {
                    var: 1,
                    kind: Kind::Data,
                    weak: true,
                },
                Shape::Unit,
                Shape::Return(GradeShape::Value, 1),
                Shape::Fun(0, 2),
                Shape::Thunk(3),
            ],
            4,
        );
        assert!(weak_arg.delays_weak());

        let weak_handle = scheme(
            vec![
                Shape::Free {
                    var: 1,
                    kind: Kind::Data,
                    weak: true,
                },
                Shape::Handle(GradeShape::Value, 0),
            ],
            1,
        );
        assert!(weak_handle.delays_weak());

        let adjacent = scheme(
            vec![
                Shape::Free {
                    var: 1,
                    kind: Kind::Data,
                    weak: true,
                },
                Shape::Int,
                Shape::Return(GradeShape::Value, 1),
                Shape::Thunk(2),
                Shape::Record(Fields {
                    labels: vec![("x".into(), 0), ("f".into(), 3)],
                    tail: Tail::Closed,
                }),
            ],
            4,
        );
        assert!(!adjacent.delays_weak());
    }

    #[test]
    fn delays_weak_includes_row_and_computation_residuals() {
        let row_delayed = result_scheme(
            vec![Shape::Record(Fields {
                labels: Vec::new(),
                tail: Tail::Open {
                    var: 0,
                    deep: true,
                    weak: true,
                },
            })],
            0,
        );
        assert!(row_delayed.delays_weak());

        let row_bare = scheme(
            vec![Shape::Record(Fields {
                labels: Vec::new(),
                tail: Tail::Open {
                    var: 0,
                    deep: true,
                    weak: true,
                },
            })],
            0,
        );
        assert!(!row_bare.delays_weak());

        let comp_delayed = scheme(
            vec![Shape::Thunk(1), Shape::FreeComp { var: 1, weak: true }],
            0,
        );
        assert!(comp_delayed.delays_weak());

        assert!(!scheme(vec![Shape::Int], 0).delays_weak());
    }

    #[test]
    fn shared_dag_walks_stay_linear_in_unique_handles() {
        let closed_dag = Binders::close(|binders| {
            let v = Ty::var(binders.ty(Kind::Data));
            (0..40).fold(v, |t, _| closed_record(&[("a", t.clone()), ("b", t)]))
        });
        assert!(closed_dag.nodes.len() <= 42);
        assert_eq!(closed_dag.quantified(), vec![Var::Ty(TyVar(0))]);

        let mut nodes = vec![Shape::Free {
            var: 0,
            kind: Kind::Data,
            weak: true,
        }];
        for _ in 0..40 {
            let prev = nodes.len() - 1;
            nodes.push(Shape::Record(Fields {
                labels: vec![("a".into(), prev), ("b".into(), prev)],
                tail: Tail::Closed,
            }));
        }
        let d40 = nodes.len() - 1;

        let data = scheme(nodes.clone(), d40);
        assert_eq!(data.weak(), vec![Var::Ty(TyVar(0))]);
        assert!(!data.delays_weak());
        assert!(!data.boundary_result_is_data());
        let closed_data = Closed::new(Arc::new(data)).expect("closed data scheme");
        assert_eq!(closed_data.weak().len(), 1);

        let delayed = result_scheme(nodes, d40);
        assert!(delayed.delays_weak());
        assert!(delayed.boundary_result_is_data());
        let closed_delayed = Closed::new(Arc::new(delayed)).expect("closed delayed scheme");
        assert_eq!(closed_delayed.weak().len(), 1);
    }

    #[test]
    fn binders_close_preserves_duplicate_spine_labels_and_rejects_dangling_graphs() {
        let dup = Binders::close(|_| {
            Ty::record(Row::extend(
                Label::Field("x".into()),
                Ty::int(),
                Row::extend(Label::Field("x".into()), Ty::string(), Row::empty()),
            ))
        });
        let Shape::Record(fields) = &dup.nodes[dup.root].shape else {
            panic!("expected record");
        };
        assert_eq!(fields.labels.len(), 2);
        assert_eq!(fields.labels[0].0, "x");
        assert_eq!(fields.labels[1].0, "x");
        assert_eq!(dup.nodes[fields.labels[0].1].shape, Shape::Int);
        assert_eq!(dup.nodes[fields.labels[1].1].shape, Shape::String);

        let empty = Arc::new(Scheme::new(Arc::new([]), 0));
        let err = Closed::new(empty).unwrap_err();
        assert!(matches!(*err.cause, DecodeCause::DanglingNode(_)));
    }

    #[test]
    fn arity_and_result_only_var_handle_finite_and_cyclic_schemes() {
        let two_arg = Binders::close(|b| {
            let a = Ty::var(b.ty(Kind::Any));
            let r = Ty::var(b.ty(Kind::Any));
            Ty::thunk(CompTy::arrows([a, Ty::int()], CompTy::pure(r)))
        });
        assert_eq!(two_arg.arity(), 2);
        assert!(two_arg.has_result_only_var());

        let id_fn = Binders::close(|b| {
            let a = Ty::var(b.ty(Kind::Any));
            Ty::thunk(CompTy::fun(a.clone(), CompTy::pure(a)))
        });
        assert_eq!(id_fn.arity(), 1);
        assert!(!id_fn.has_result_only_var());

        let cyclic_fun = scheme(vec![Shape::Thunk(1), Shape::Fun(2, 1), Shape::Int], 0);
        assert_eq!(cyclic_fun.arity(), 1);
        assert!(!cyclic_fun.has_result_only_var());
    }
}
