//! Type schemes: closed or weak-residual type graphs, shared with
//! [`super::Site`].
//!
//! Cycles are graph back-edges. Free variables record kind or row depth as
//! applicable, and are universally quantified (`weak == false`) or
//! unit-scoped residuals (`weak == true`).

use super::kind::Kind;
use super::site::{
    CompIx, CompShape, Fields, GradeShape, Graph, Ix, Node, RawGraph, Tail, ValIx, ValShape,
};
use super::{
    CompTy, CompTyNode, CompTyVar, Grade, GradeVar, Row, RowNode, RowVar, Ty, TyNode, TyVar,
};
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(any(test, feature = "test-util"))]
use {super::Var, std::collections::BTreeSet};

/// A polymorphic or weak-residual type scheme.
pub type Scheme = Graph;

impl Scheme {
    /// The outer thunk's parameters in order, and the computation its arrow
    /// spine ends at; `None` when the root is no thunk.
    pub(crate) fn spine(&self) -> Option<(Vec<ValIx>, CompIx)> {
        let ValShape::Thunk(mut c) = self[self.root()].shape else {
            return None;
        };
        let mut params = Vec::new();
        // Every cycle passes through data, so an arrow spine ends.
        while let CompShape::Fun(param, rest) = self[c].shape {
            params.push(param);
            c = rest;
        }
        Some((params, c))
    }

    /// The outer thunk's parameters and final result type, when its spine
    /// ends in a return.
    #[cfg(any(test, feature = "test-util"))]
    fn result(&self) -> Option<(Vec<ValIx>, ValIx)> {
        let (params, end) = self.spine()?;
        match self[end].shape {
            CompShape::Return(_, ret) => Some((params, ret)),
            CompShape::Fun(..) | CompShape::Free { .. } => None,
        }
    }

    /// Every variable reachable from `from`, with whether it is weak.
    #[cfg(any(test, feature = "test-util"))]
    fn vars(&self, from: Ix) -> BTreeSet<(Var, bool)> {
        self.reach(from)
            .into_iter()
            .filter_map(|ix| self.var(ix))
            .collect()
    }

    /// The weak residuals reachable from the root, in sort order (`Ty`,
    /// `Comp`, `Row`, each ascending by id).
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn weak(&self) -> Vec<Var> {
        (self.vars(Ix::Val(self.root())).into_iter())
            .filter_map(|(var, weak)| weak.then_some(var))
            .collect()
    }

    pub(crate) fn has_weak(&self) -> bool {
        self.reach(Ix::Val(self.root()))
            .into_iter()
            .any(|ix| self.var(ix).is_some_and(|(_, weak)| weak))
    }

    /// Whether a weak variable is reachable beneath a thunk or handle.
    pub(crate) fn delays_weak(&self) -> bool {
        let delays = |ix: Ix| matches!(ix, Ix::Val(v) if matches!(self[v].shape, ValShape::Thunk(_) | ValShape::Handle(..)));
        let mut seen = vec![[false; 2]; self.size()];
        let mut pending = vec![(Ix::Val(self.root()), false)];
        while let Some((ix, delayed)) = pending.pop() {
            if std::mem::replace(&mut seen[self.dense(ix)][usize::from(delayed)], true) {
                continue;
            }
            let delayed = delayed || delays(ix);
            if delayed && self.var(ix).is_some_and(|(_, weak)| weak) {
                return true;
            }
            pending.extend(self.children(ix).map(|child| (child, delayed)));
        }
        false
    }

    /// The `∀`-bound variables reachable from the root, in sort order
    /// (`Ty`, `Comp`, `Row`, `Grade`, each ascending by id).
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn quantified(&self) -> Vec<Var> {
        (self.vars(Ix::Val(self.root())).into_iter())
            .filter_map(|(var, weak)| (!weak).then_some(var))
            .collect()
    }

    /// Whether the declared final result is first-order data, including open
    /// variables and cycles. Does not check the outer thunk or its arguments.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn boundary_result_is_data(&self) -> bool {
        fn is_data(scheme: &Scheme, id: ValIx, seen: &mut [bool]) -> bool {
            if std::mem::replace(&mut seen[id.0], true) {
                return true;
            }
            match &scheme[id].shape {
                ValShape::Unit
                | ValShape::Bytes
                | ValShape::Bool
                | ValShape::Int
                | ValShape::Float
                | ValShape::String => true,
                ValShape::List(elem) | ValShape::Map(elem) => is_data(scheme, *elem, seen),
                ValShape::Record(fields) | ValShape::Variant(fields) => {
                    matches!(fields.tail, Tail::Closed | Tail::Open { deep: true, .. })
                        && fields
                            .labels
                            .iter()
                            .all(|&(_, field)| is_data(scheme, field, seen))
                }
                ValShape::Free { kind, .. } => *kind <= Kind::Data,
                ValShape::Thunk(_) | ValShape::Handle(..) => false,
            }
        }

        self.result()
            .is_some_and(|(_, ret)| is_data(self, ret, &mut vec![false; self.vals().len()]))
    }

    /// Whether a parameter mentions a `nonunit` variable, through which an
    /// undecided `()` would reach the builtin unjudged.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn has_nonunit_argument(&self) -> bool {
        let Some((params, _)) = self.result() else {
            return false;
        };
        params
            .into_iter()
            .flat_map(|param| self.reach(Ix::Val(param)))
            .any(|ix| {
                matches!(ix, Ix::Val(v) if matches!(
                    self[v].shape,
                    ValShape::Free { kind: Kind::Nonunit, .. }
                ))
            })
    }

    /// Whether the declared result quantifies a `TyVar` or `RowVar` not
    /// mentioned in any parameter.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn has_result_only_var(&self) -> bool {
        let Some((params, ret)) = self.result() else {
            return false;
        };
        let data_vars = |from: ValIx| {
            self.vars(Ix::Val(from))
                .into_iter()
                .filter(|&(var, weak)| !weak && matches!(var, Var::Ty(_) | Var::Row(_)))
        };
        let args: BTreeSet<_> = params.into_iter().flat_map(data_vars).collect();
        data_vars(ret).any(|var| !args.contains(&var))
    }
}

/// A local supply of universal binders, distinct within each sort.
#[derive(Debug, Default)]
pub struct Binders {
    /// Each type binder's kind, by id.
    tys: Vec<Kind>,
    comps: usize,
    /// Each row binder's depth, by id.
    rows: Vec<bool>,
    grades: usize,
}

impl Binders {
    /// Lower `rule`'s finite `Ty` under the binders it drew into a scheme.
    /// Each occurrence lowers to its own node and only a binder is shared, as
    /// in embedding, so each instantiates to its own slot, which carries its
    /// use's rank and witness; a lowered node carries no live rank. Time and
    /// space are proportional to the `Ty` unfolded as a tree, so `close` is
    /// for hand-written declarations.
    ///
    /// # Panics
    /// If the type writes a variable `rule` did not draw here.
    pub(crate) fn close(rule: impl FnOnce(&mut Self) -> Ty) -> Arc<Scheme> {
        let mut binders = Self::default();
        let ty = rule(&mut binders);
        let mut lower = Lower {
            binders: &binders,
            vals: Vec::new(),
            comps: Vec::new(),
            ty_vars: HashMap::new(),
            comp_vars: HashMap::new(),
        };
        let root = lower.ty(&ty);
        let raw = RawGraph {
            vals: lower.vals,
            comps: lower.comps,
            root,
        };
        Arc::new(Scheme::new(raw).expect("a declared type is a well-formed graph"))
    }

    pub fn ty(&mut self, kind: Kind) -> TyVar {
        let v = TyVar(next_id(self.tys.len()));
        self.tys.push(kind);
        v
    }

    pub fn comp(&mut self) -> CompTyVar {
        let v = CompTyVar(next_id(self.comps));
        self.comps += 1;
        v
    }

    /// A deep row's every field is `data`.
    pub fn row(&mut self, deep: bool) -> RowVar {
        let v = RowVar(next_id(self.rows.len()));
        self.rows.push(deep);
        v
    }

    pub fn grade(&mut self) -> GradeVar {
        let v = GradeVar(next_id(self.grades));
        self.grades += 1;
        v
    }
}

struct Lower<'a> {
    binders: &'a Binders,
    vals: Vec<Node<ValShape>>,
    comps: Vec<Node<CompShape>>,
    ty_vars: HashMap<TyVar, ValIx>,
    comp_vars: HashMap<CompTyVar, CompIx>,
}

impl Lower<'_> {
    fn push_val(&mut self, shape: ValShape) -> ValIx {
        self.vals.push(Node {
            shape,
            witness: None,
            param: None,
        });
        ValIx(self.vals.len() - 1)
    }

    fn push_comp(&mut self, shape: CompShape) -> CompIx {
        self.comps.push(Node {
            shape,
            witness: None,
            param: None,
        });
        CompIx(self.comps.len() - 1)
    }

    fn ty(&mut self, ty: &Ty) -> ValIx {
        let shape = match ty.node() {
            TyNode::Var(v) => {
                if let Some(&id) = self.ty_vars.get(v) {
                    return id;
                }
                let &kind = (self.binders.tys.get(v.0 as usize))
                    .unwrap_or_else(|| panic!("builtin scheme: undrawn type variable {v:?}"));
                let id = self.push_val(ValShape::Free {
                    var: v.0,
                    kind,
                    weak: false,
                });
                self.ty_vars.insert(*v, id);
                return id;
            }
            TyNode::Unit => ValShape::Unit,
            TyNode::Bytes => ValShape::Bytes,
            TyNode::Bool => ValShape::Bool,
            TyNode::Int => ValShape::Int,
            TyNode::Float => ValShape::Float,
            TyNode::String => ValShape::String,
            TyNode::List(a) => ValShape::List(self.ty(a)),
            TyNode::Map(a) => ValShape::Map(self.ty(a)),
            TyNode::Handle(g, a) => ValShape::Handle(self.grade(*g), self.ty(a)),
            TyNode::Record(r) => ValShape::Record(self.fields(r)),
            TyNode::Variant(r) => ValShape::Variant(self.fields(r)),
            TyNode::Thunk(c) => ValShape::Thunk(self.comp(c)),
        };
        self.push_val(shape)
    }

    fn comp(&mut self, cty: &CompTy) -> CompIx {
        let shape = match cty.node() {
            CompTyNode::Var(v) => {
                if let Some(&id) = self.comp_vars.get(v) {
                    return id;
                }
                assert!(
                    (v.0 as usize) < self.binders.comps,
                    "builtin scheme: undrawn computation variable {v:?}"
                );
                let id = self.push_comp(CompShape::Free {
                    var: v.0,
                    weak: false,
                });
                self.comp_vars.insert(*v, id);
                return id;
            }
            CompTyNode::Return(g, a) => CompShape::Return(self.grade(*g), self.ty(a)),
            CompTyNode::Fun(a, b) => CompShape::Fun(self.ty(a), self.comp(b)),
        };
        self.push_comp(shape)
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
                    let &deep = (self.binders.rows.get(v.0 as usize))
                        .unwrap_or_else(|| panic!("builtin scheme: undrawn row variable {v:?}"));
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
                    (v.0 as usize) < self.binders.grades,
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

    fn node<S>(shape: S) -> Node<S> {
        Node {
            shape,
            witness: None,
            param: None,
        }
    }

    fn scheme(vals: Vec<ValShape>, comps: Vec<CompShape>, root: usize) -> Scheme {
        Scheme::new(RawGraph {
            vals: vals.into_iter().map(node).collect(),
            comps: comps.into_iter().map(node).collect(),
            root: ValIx(root),
        })
        .expect("a well-formed graph")
    }

    /// `{Returns result}` over `vals`.
    fn result_scheme(mut vals: Vec<ValShape>, result: usize) -> Scheme {
        vals.push(ValShape::Thunk(CompIx(0)));
        let root = vals.len() - 1;
        scheme(
            vals,
            vec![CompShape::Return(GradeShape::Value, ValIx(result))],
            root,
        )
    }

    fn weak_data(var: u32) -> ValShape {
        ValShape::Free {
            var,
            kind: Kind::Data,
            weak: true,
        }
    }

    fn record(labels: &[(&str, usize)]) -> ValShape {
        ValShape::Record(Fields {
            labels: labels
                .iter()
                .map(|&(name, id)| (name.into(), ValIx(id)))
                .collect(),
            tail: Tail::Closed,
        })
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
                        ValShape::Free { var: 0, kind, weak },
                        ValShape::List(ValIx(0)),
                        ValShape::Map(ValIx(1)),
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
                for shape in [ValShape::Record(fields()), ValShape::Variant(fields())] {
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
        let data_cycle = result_scheme(vec![ValShape::List(ValIx(0))], 0);
        assert!(data_cycle.boundary_result_is_data());

        let handle_cycle = result_scheme(
            vec![
                ValShape::Handle(GradeShape::Value, ValIx(1)),
                ValShape::List(ValIx(0)),
            ],
            0,
        );
        assert!(!handle_cycle.boundary_result_is_data());
    }

    #[test]
    fn boundary_data_check_follows_the_arrow_spine_to_a_final_result() {
        let finite = scheme(
            vec![ValShape::Thunk(CompIx(0)), ValShape::Int, ValShape::String],
            vec![
                CompShape::Fun(ValIx(1), CompIx(1)),
                CompShape::Return(GradeShape::Value, ValIx(2)),
            ],
            0,
        );
        assert!(finite.boundary_result_is_data());

        let open = scheme(
            vec![ValShape::Thunk(CompIx(0)), ValShape::Int],
            vec![
                CompShape::Fun(ValIx(1), CompIx(1)),
                CompShape::Free {
                    var: 0,
                    weak: false,
                },
            ],
            0,
        );
        assert!(!open.boundary_result_is_data());
    }

    #[test]
    fn delays_weak_follows_mu_equations_in_each_context() {
        // 0: weak Data var, 1: rec = [item: 0, next: 1], 2: {Returns 1}
        let base = || {
            vec![
                weak_data(1),
                record(&[("item", 0), ("next", 1)]),
                ValShape::Thunk(CompIx(0)),
            ]
        };
        let with = |extra: ValShape| {
            let mut vals = base();
            vals.push(extra);
            vals
        };
        let ret = || vec![CompShape::Return(GradeShape::Value, ValIx(1))];
        let cases = [
            (scheme(base(), ret(), 2), true),
            (scheme(with(record(&[("d", 1), ("f", 2)])), ret(), 3), true),
            (scheme(with(record(&[("f", 2), ("d", 1)])), ret(), 3), true),
            (scheme(with(record(&[("d", 1)])), ret(), 3), false),
            (scheme(vec![ValShape::Int], Vec::new(), 0), false),
        ];

        for (s, expected) in cases {
            assert_eq!(s.delays_weak(), expected, "{s}");
        }
    }

    #[test]
    fn delays_weak_checks_arguments_and_payloads_but_not_adjacent_data() {
        let weak_arg = scheme(
            vec![weak_data(1), ValShape::Unit, ValShape::Thunk(CompIx(1))],
            vec![
                CompShape::Return(GradeShape::Value, ValIx(1)),
                CompShape::Fun(ValIx(0), CompIx(0)),
            ],
            2,
        );
        assert!(weak_arg.delays_weak());

        let weak_handle = scheme(
            vec![weak_data(1), ValShape::Handle(GradeShape::Value, ValIx(0))],
            Vec::new(),
            1,
        );
        assert!(weak_handle.delays_weak());

        // A free grade is quantified, never a residual.
        let graded = scheme(
            vec![
                ValShape::Unit,
                ValShape::Handle(GradeShape::Free(0), ValIx(0)),
            ],
            Vec::new(),
            1,
        );
        assert!(!graded.delays_weak());
        assert_eq!(graded.quantified(), vec![Var::Grade(GradeVar(0))]);

        let adjacent = scheme(
            vec![
                weak_data(1),
                ValShape::Int,
                ValShape::Thunk(CompIx(0)),
                record(&[("x", 0), ("f", 2)]),
            ],
            vec![CompShape::Return(GradeShape::Value, ValIx(1))],
            3,
        );
        assert!(!adjacent.delays_weak());
    }

    #[test]
    fn delays_weak_includes_row_and_computation_residuals() {
        let open_weak = || {
            ValShape::Record(Fields {
                labels: Vec::new(),
                tail: Tail::Open {
                    var: 0,
                    deep: true,
                    weak: true,
                },
            })
        };
        assert!(result_scheme(vec![open_weak()], 0).delays_weak());
        assert!(!scheme(vec![open_weak()], Vec::new(), 0).delays_weak());

        let comp_delayed = scheme(
            vec![ValShape::Thunk(CompIx(0))],
            vec![CompShape::Free { var: 1, weak: true }],
            0,
        );
        assert!(comp_delayed.delays_weak());

        assert!(!scheme(vec![ValShape::Int], Vec::new(), 0).delays_weak());
    }

    #[test]
    fn shared_dag_walks_stay_linear_in_unique_handles() {
        let mut vals = vec![weak_data(0)];
        for prev in 0..40 {
            vals.push(record(&[("a", prev), ("b", prev)]));
        }
        let d40 = vals.len() - 1;

        let data = scheme(vals.clone(), Vec::new(), d40);
        assert_eq!(data.weak(), vec![Var::Ty(TyVar(0))]);
        assert!(!data.delays_weak());
        assert!(!data.boundary_result_is_data());

        let delayed = result_scheme(vals, d40);
        assert!(delayed.delays_weak());
        assert!(delayed.boundary_result_is_data());
    }

    #[test]
    fn binders_close_shares_a_node_only_where_it_shares_a_binder() {
        let leaves = Binders::close(|_| closed_record(&[("a", Ty::string()), ("b", Ty::string())]));
        let strings = leaves.vals().iter().filter(|n| n.shape == ValShape::String);
        assert_eq!(strings.count(), 2, "{leaves}");

        let binder = Binders::close(|b| {
            let alpha = Ty::var(b.ty(Kind::Data));
            closed_record(&[("a", alpha.clone()), ("b", alpha)])
        });
        let ValShape::Record(fields) = &binder[binder.root()].shape else {
            panic!("expected record: {binder}");
        };
        assert_eq!(fields.labels[0].1, fields.labels[1].1, "{binder}");
        assert_eq!(binder.quantified(), vec![Var::Ty(TyVar(0))]);
        assert_eq!(binder.vals().len(), 2, "{binder}");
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
        let ValShape::Record(fields) = &dup[dup.root()].shape else {
            panic!("expected record");
        };
        assert_eq!(fields.labels.len(), 2);
        assert_eq!(fields.labels[0].0, "x");
        assert_eq!(fields.labels[1].0, "x");
        assert_eq!(dup[fields.labels[0].1].shape, ValShape::Int);
        assert_eq!(dup[fields.labels[1].1].shape, ValShape::String);

        let empty = RawGraph {
            vals: Vec::new(),
            comps: Vec::new(),
            root: ValIx(0),
        };
        let err = Scheme::new(empty).unwrap_err();
        assert!(matches!(*err.cause, DecodeCause::DanglingNode { .. }));
    }

    #[test]
    fn result_only_var_reads_the_arrow_spine() {
        let two_arg = Binders::close(|b| {
            let a = Ty::var(b.ty(Kind::Any));
            let r = Ty::var(b.ty(Kind::Any));
            Ty::thunk(CompTy::arrows([a, Ty::int()], CompTy::pure(r)))
        });
        assert!(two_arg.has_result_only_var());

        let id_fn = Binders::close(|b| {
            let a = Ty::var(b.ty(Kind::Any));
            Ty::thunk(CompTy::fun(a.clone(), CompTy::pure(a)))
        });
        assert!(!id_fn.has_result_only_var());

        let value = Binders::close(|_| Ty::int());
        assert!(!value.has_result_only_var());
    }
}
