//! Simultaneous substitution, memoized on interned handles so a shared DAG is
//! rebuilt once per distinct subterm rather than unrolled into a tree.

use crate::ty::{
    CompTy, CompTyNode, CompTyVar, Grade, GradeVar, Row, RowNode, RowVar, Ty, TyNode, TyVar,
};
use std::collections::HashMap;

/// A simultaneous substitution, read at each variable leaf.
pub(super) trait Subst {
    fn ty_var(&self, v: TyVar) -> Option<Ty>;
    fn comp_var(&self, v: CompTyVar) -> Option<CompTy>;
    fn row_var(&self, v: RowVar) -> Option<Row>;
    fn grade_var(&self, v: GradeVar) -> Option<Grade>;
}

/// `subst` applied to terms, each distinct handle substituted once.
pub(super) struct Memo<'a, S> {
    subst: &'a S,
    tys: HashMap<Ty, Ty>,
    rows: HashMap<Row, Row>,
    comps: HashMap<CompTy, CompTy>,
}

impl<'a, S: Subst> Memo<'a, S> {
    pub(super) fn new(subst: &'a S) -> Self {
        Self {
            subst,
            tys: HashMap::new(),
            rows: HashMap::new(),
            comps: HashMap::new(),
        }
    }

    pub(super) fn ty(&mut self, ty: &Ty) -> Ty {
        if ty.is_ground() {
            return ty.clone();
        }
        if let Some(hit) = self.tys.get(ty) {
            return hit.clone();
        }
        let out = match ty.node() {
            TyNode::Var(v) => self.subst.ty_var(*v).unwrap_or_else(|| ty.clone()),
            TyNode::List(a) => Ty::list(self.ty(a)),
            TyNode::Map(a) => Ty::map(self.ty(a)),
            TyNode::Handle(g, a) => Ty::handle(self.grade(*g), self.ty(a)),
            TyNode::Record(r) => Ty::record(self.row(r)),
            TyNode::Variant(r) => Ty::variant(self.row(r)),
            TyNode::Thunk(b) => Ty::thunk(self.comp(b)),
            // Enumerated, not `_`: cloning a new variable-carrying `Ty`
            // unsubstituted would be variable capture.
            TyNode::Unit
            | TyNode::Bytes
            | TyNode::Bool
            | TyNode::Int
            | TyNode::Float
            | TyNode::String => ty.clone(),
        };
        self.tys.insert(ty.clone(), out.clone());
        out
    }

    pub(super) fn row(&mut self, row: &Row) -> Row {
        if row.is_ground() {
            return row.clone();
        }
        if let Some(hit) = self.rows.get(row) {
            return hit.clone();
        }
        let out = match row.node() {
            RowNode::Empty => Row::empty(),
            RowNode::Var(v) => self.subst.row_var(*v).unwrap_or_else(|| row.clone()),
            RowNode::Extend(l, ty, rest) => Row::extend(l.clone(), self.ty(ty), self.row(rest)),
        };
        self.rows.insert(row.clone(), out.clone());
        out
    }

    pub(super) fn comp(&mut self, cty: &CompTy) -> CompTy {
        if cty.is_ground() {
            return cty.clone();
        }
        if let Some(hit) = self.comps.get(cty) {
            return hit.clone();
        }
        let out = match cty.node() {
            CompTyNode::Var(v) => self.subst.comp_var(*v).unwrap_or_else(|| cty.clone()),
            CompTyNode::Return(grade, a) => CompTy::ret(self.grade(*grade), self.ty(a)),
            CompTyNode::Fun(a, b) => CompTy::fun(self.ty(a), self.comp(b)),
        };
        self.comps.insert(cty.clone(), out.clone());
        out
    }

    fn grade(&self, grade: Grade) -> Grade {
        match grade {
            Grade::Var(v) => self.subst.grade_var(v).unwrap_or(grade),
            Grade::Value | Grade::Output => grade,
        }
    }
}
