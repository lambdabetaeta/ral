//! Rendering types as text, for error messages and `:type` output.
//!
//! Pure functions over the type algebra and [`Scheme`] graphs; nothing here
//! consults the unifier.  A diagnostic that prints two types must give a shared
//! variable the same name in both, so callers first build one [`FmtCtx`] over
//! everything they are about to render: it mints Greek letters in
//! first-appearance order.

use super::scheme::Scheme;
use super::site::{Fields, GradeShape, Id, Node, Shape, Tail};
use super::{
    CompTy, CompTyNode, CompTyVar, Grade, GradeVar, Head, Kind, Row, RowNode, RowVar, TAG_PREFIX,
    Ty, TyNode, TyVar, Var,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

// One alphabet per kind of unification variable, kept disjoint so a letter
// alone tells the reader which kind it names.
const TY_LETTERS: &[&str] = &["α", "β", "γ", "δ", "ε", "ζ", "η", "θ", "ι", "κ"];
const COMP_LETTERS: &[&str] = &["ϕ", "χ", "ψ", "ω"];
const ROW_LETTERS: &[&str] = &["ρ", "σ", "τ", "υ"];
const GRADE_LETTERS: &[&str] = &["ν", "ξ", "ο", "π"];

fn pick(letters: &[&str], idx: usize) -> String {
    if idx < letters.len() {
        letters[idx].to_string()
    } else {
        format!("{}{}", letters[idx % letters.len()], idx / letters.len())
    }
}

/// Display names for unification variables in finite diagnostic types.
///
/// A variable absent from the map prints as a placeholder (`_`, or `...` for
/// a row tail) — right for a single type, wrong for a diagnostic naming two,
/// which must go through [`FmtCtx::for_value_types`].
#[allow(clippy::struct_field_names)] // one map per variable sort; the sort is the prefix.
#[derive(Default)]
pub struct FmtCtx {
    pub(crate) ty_names: HashMap<TyVar, String>,
    pub(crate) comp_names: HashMap<CompTyVar, String>,
    pub(crate) row_names: HashMap<RowVar, String>,
    pub(crate) grade_names: HashMap<GradeVar, String>,
}

/// Pointer-keyed visited sets keep pre-order absorption linear on shared DAGs.
#[derive(Default)]
struct SeenPtrs {
    tys: HashSet<*const TyNode>,
    comps: HashSet<*const CompTyNode>,
    rows: HashSet<*const RowNode>,
}

impl FmtCtx {
    fn ty_name(&self, v: TyVar) -> String {
        self.ty_names.get(&v).cloned().unwrap_or_else(|| "_".into())
    }

    fn row_name(&self, v: RowVar) -> Option<String> {
        self.row_names.get(&v).cloned()
    }

    fn comp_name(&self, v: CompTyVar) -> String {
        self.comp_names
            .get(&v)
            .cloned()
            .unwrap_or_else(|| "_".into())
    }

    fn grade_name(&self, v: GradeVar) -> String {
        self.grade_names
            .get(&v)
            .cloned()
            .unwrap_or_else(|| "_".into())
    }

    /// Name every unification variable in `types`, in first-appearance order.
    /// Pass every type that will be rendered side by side, so a variable they
    /// share gets one name.
    pub(crate) fn for_value_types(types: &[&Ty]) -> Self {
        let mut ctx = Self::default();
        let mut seen = SeenPtrs::default();
        for t in types {
            ctx.absorb_ty(t, &mut seen);
        }
        ctx
    }

    /// [`Self::for_value_types`], for computations.
    pub(crate) fn for_comp_types(types: &[&CompTy]) -> Self {
        let mut ctx = Self::default();
        let mut seen = SeenPtrs::default();
        for t in types {
            ctx.absorb_comp(t, &mut seen);
        }
        ctx
    }

    fn absorb_grade(&mut self, grade: Grade, payload: &Ty) {
        if let Grade::Var(v) = grade
            && !ty_excludes_unit(payload)
        {
            let idx = self.grade_names.len();
            self.grade_names
                .entry(v)
                .or_insert_with(|| pick(GRADE_LETTERS, idx));
        }
    }

    fn absorb_ty(&mut self, ty: &Ty, seen: &mut SeenPtrs) {
        if !seen.tys.insert(std::ptr::from_ref(ty.node())) {
            return;
        }
        match ty.node() {
            TyNode::Unit
            | TyNode::Bytes
            | TyNode::Bool
            | TyNode::Int
            | TyNode::Float
            | TyNode::String => {}
            TyNode::Var(v) => {
                let idx = self.ty_names.len();
                self.ty_names
                    .entry(*v)
                    .or_insert_with(|| pick(TY_LETTERS, idx));
            }
            TyNode::List(a) | TyNode::Map(a) => self.absorb_ty(a, seen),
            TyNode::Handle(g, a) => {
                self.absorb_grade(*g, a);
                self.absorb_ty(a, seen);
            }
            TyNode::Record(r) | TyNode::Variant(r) => self.absorb_row(r, seen),
            TyNode::Thunk(b) => self.absorb_comp(b, seen),
        }
    }

    fn absorb_comp(&mut self, cty: &CompTy, seen: &mut SeenPtrs) {
        if !seen.comps.insert(std::ptr::from_ref(cty.node())) {
            return;
        }
        match cty.node() {
            CompTyNode::Var(v) => {
                let idx = self.comp_names.len();
                self.comp_names
                    .entry(*v)
                    .or_insert_with(|| pick(COMP_LETTERS, idx));
            }
            CompTyNode::Return(g, a) => {
                self.absorb_grade(*g, a);
                self.absorb_ty(a, seen);
            }
            CompTyNode::Fun(a, b) => {
                self.absorb_ty(a, seen);
                self.absorb_comp(b, seen);
            }
        }
    }

    fn absorb_row(&mut self, row: &Row, seen: &mut SeenPtrs) {
        if !seen.rows.insert(std::ptr::from_ref(row.node())) {
            return;
        }
        match row.node() {
            RowNode::Empty => {}
            RowNode::Var(v) => {
                let idx = self.row_names.len();
                self.row_names
                    .entry(*v)
                    .or_insert_with(|| pick(ROW_LETTERS, idx));
            }
            RowNode::Extend(_, ty, rest) => {
                self.absorb_ty(ty, seen);
                self.absorb_row(rest, seen);
            }
        }
    }
}

fn ty_excludes_unit(ty: &Ty) -> bool {
    !matches!(ty.node(), TyNode::Unit | TyNode::Var(_))
}

impl fmt::Display for Ty {
    /// Variables print as placeholders; a diagnostic naming several types
    /// goes through [`FmtCtx::for_value_types`] instead.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&fmt_ty_ctx(self, &FmtCtx::default()))
    }
}

pub fn fmt_ty_ctx(ty: &Ty, ctx: &FmtCtx) -> String {
    match ty.node() {
        TyNode::Unit => "Unit".into(),
        TyNode::Bytes => "Bytes".into(),
        TyNode::Bool => "Bool".into(),
        TyNode::Int => "Integer".into(),
        TyNode::Float => "Float".into(),
        TyNode::String => "String".into(),
        TyNode::Handle(g, a) => {
            let producer = fmt_producer(*g, a, ctx);
            if producer.contains(' ') {
                format!("Handle ({producer})")
            } else {
                format!("Handle {producer}")
            }
        }
        TyNode::Var(v) => ctx.ty_name(*v),
        TyNode::List(a) => format!("[{}]", fmt_ty_ctx(a, ctx)),
        TyNode::Map(a) => format!("Map {}", fmt_ty_ctx(a, ctx)),
        TyNode::Record(r) => format!("[{}]", fmt_row_with_sep(r, ctx, ", ", "")),
        TyNode::Variant(r) => format!("[{}]", fmt_row_with_sep(r, ctx, " | ", "`")),
        TyNode::Thunk(b) => format!("{{{}}}", fmt_comp_ty_ctx(b, ctx)),
    }
}

/// Shared body for record and variant rows. `tail_sigil` marks an open tail as
/// belonging to that row kind; a named tail appends its row variable.
fn fmt_row_with_sep(row: &Row, ctx: &FmtCtx, sep: &str, tail_sigil: &str) -> String {
    let parts: Vec<String> = row
        .fields()
        .map(|(l, ty)| format!("{l}: {}", fmt_ty_ctx(ty, ctx)))
        .collect();
    let tail = match row.tail().node() {
        RowNode::Var(v) => Some(match ctx.row_name(*v) {
            Some(name) => format!("{tail_sigil}...{name}"),
            None => format!("{tail_sigil}..."),
        }),
        _ => None,
    };
    join_row(&parts, tail, sep)
}

pub fn fmt_comp_ty_ctx(cty: &CompTy, ctx: &FmtCtx) -> String {
    match cty.node() {
        CompTyNode::Var(v) => ctx.comp_name(*v),
        CompTyNode::Fun(a, b) => format!("{} → {}", fmt_ty_ctx(a, ctx), fmt_comp_ty_ctx(b, ctx)),
        CompTyNode::Return(g, a) => fmt_producer(*g, a, ctx),
    }
}

/// An `F` under its grade: what a `Return` prints as, and what a handle holds.
fn fmt_producer(grade: Grade, a: &Ty, ctx: &FmtCtx) -> String {
    match grade {
        Grade::Output => "Command".into(),
        Grade::Value => format!("Returns {}", fmt_ty_ctx(a, ctx)),
        Grade::Var(_) if ty_excludes_unit(a) => format!("Returns {}", fmt_ty_ctx(a, ctx)),
        Grade::Var(v) => format!("Command[{}] {}", ctx.grade_name(v), fmt_ty_ctx(a, ctx)),
    }
}

fn join_row(parts: &[String], tail: Option<String>, sep: &str) -> String {
    match (parts.is_empty(), tail) {
        (true, None) => String::new(),
        (true, Some(t)) => t,
        (false, None) => parts.join(sep),
        (false, Some(t)) => format!("{}{sep}{t}", parts.join(sep)),
    }
}

/// A scheme with its ∀ prefix, rendered directly over its type graph.
///
/// The outer `Thunk` is stripped, so a command reads `Command`, not `{Command}`.
impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&render_scheme(self))
    }
}

fn is_comp_shape(shape: &Shape) -> bool {
    matches!(
        shape,
        Shape::Return(..) | Shape::Fun(..) | Shape::FreeComp { .. }
    )
}

fn shape_excludes_unit(nodes: &[Node], id: Id) -> bool {
    match nodes[id].shape {
        Shape::Unit => false,
        Shape::Free { kind, .. } => !kind.admits(Head::Unit),
        _ => true,
    }
}

/// Coinductive bisimilarity of two nodes in a type graph, so unrolled prefixes
/// above a cyclic binder print directly as that binder.
fn nodes_bisim(nodes: &[Node], a: Id, b: Id, seen: &mut HashSet<(Id, Id)>) -> bool {
    if a == b || !seen.insert((a, b)) {
        return true;
    }
    match (&nodes[a].shape, &nodes[b].shape) {
        (Shape::Unit, Shape::Unit)
        | (Shape::Bytes, Shape::Bytes)
        | (Shape::Bool, Shape::Bool)
        | (Shape::Int, Shape::Int)
        | (Shape::Float, Shape::Float)
        | (Shape::String, Shape::String) => true,
        (Shape::List(x), Shape::List(y))
        | (Shape::Map(x), Shape::Map(y))
        | (Shape::Thunk(x), Shape::Thunk(y)) => nodes_bisim(nodes, *x, *y, seen),
        (Shape::Handle(g, x), Shape::Handle(h, y)) | (Shape::Return(g, x), Shape::Return(h, y)) => {
            g == h && nodes_bisim(nodes, *x, *y, seen)
        }
        (Shape::Fun(p, x), Shape::Fun(q, y)) => {
            nodes_bisim(nodes, *p, *q, seen) && nodes_bisim(nodes, *x, *y, seen)
        }
        (Shape::Record(x), Shape::Record(y)) | (Shape::Variant(x), Shape::Variant(y)) => {
            x.tail == y.tail
                && x.labels.len() == y.labels.len()
                && x.labels
                    .iter()
                    .zip(&y.labels)
                    .all(|((l, u), (m, v))| l == m && nodes_bisim(nodes, *u, *v, seen))
        }
        (
            Shape::Free {
                var: v1,
                kind: k1,
                weak: w1,
            },
            Shape::Free {
                var: v2,
                kind: k2,
                weak: w2,
            },
        ) => v1 == v2 && k1 == k2 && w1 == w2,
        (Shape::FreeComp { var: v1, weak: w1 }, Shape::FreeComp { var: v2, weak: w2 }) => {
            v1 == v2 && w1 == w2
        }
        _ => false,
    }
}

struct Scan<'a> {
    nodes: &'a [Node],
    visited: Vec<bool>,
    on_stack: Vec<bool>,
    forall_tys: BTreeMap<u32, Kind>,
    forall_comps: BTreeSet<u32>,
    forall_rows: BTreeMap<u32, bool>,
    visible_grades: BTreeSet<u32>,
    ty_mus: Vec<Id>,
    comp_mus: Vec<Id>,
}

impl Scan<'_> {
    fn dfs(&mut self, id: Id) {
        if std::mem::replace(&mut self.visited[id], true) {
            return;
        }
        self.on_stack[id] = true;
        match &self.nodes[id].shape {
            Shape::Unit
            | Shape::Bytes
            | Shape::Bool
            | Shape::Int
            | Shape::Float
            | Shape::String
            | Shape::Free { weak: true, .. }
            | Shape::FreeComp { weak: true, .. } => {}
            Shape::Free {
                var,
                kind,
                weak: false,
            } => {
                self.forall_tys.entry(*var).or_insert(*kind);
            }
            Shape::FreeComp { var, weak: false } => {
                self.forall_comps.insert(*var);
            }
            Shape::List(a) | Shape::Map(a) | Shape::Thunk(a) => self.edge(*a),
            Shape::Handle(grade, a) | Shape::Return(grade, a) => {
                if let GradeShape::Free(g) = *grade
                    && !shape_excludes_unit(self.nodes, *a)
                {
                    self.visible_grades.insert(g);
                }
                self.edge(*a);
            }
            Shape::Fun(a, b) => {
                self.edge(*a);
                self.edge(*b);
            }
            Shape::Record(fields) | Shape::Variant(fields) => {
                if let Tail::Open {
                    var,
                    deep,
                    weak: false,
                } = fields.tail
                {
                    self.forall_rows.entry(var).or_insert(deep);
                }
                for &(_, child) in &fields.labels {
                    self.edge(child);
                }
            }
        }
        self.on_stack[id] = false;
    }

    fn edge(&mut self, target: Id) {
        if self.on_stack[target] {
            // A back-edge onto a `Thunk(c)` whose body `c` is already on the
            // active stack binds `c` as a computation `μϕ`, keeping CBPV
            // thunk cycles crisp (e.g. `μϕ. Returns [{ϕ}]`).
            let binder = match self.nodes[target].shape {
                Shape::Thunk(c) if self.on_stack[c] => c,
                _ => target,
            };
            self.mark_mu(binder);
        } else {
            self.dfs(target);
        }
    }

    fn mark_mu(&mut self, binder: Id) {
        let list = if is_comp_shape(&self.nodes[binder].shape) {
            &mut self.comp_mus
        } else {
            &mut self.ty_mus
        };
        if !list
            .iter()
            .any(|&existing| nodes_bisim(self.nodes, binder, existing, &mut HashSet::new()))
        {
            list.push(binder);
        }
    }
}

struct SchemeRenderer<'a> {
    nodes: &'a [Node],
    ty_names: HashMap<(u32, bool), String>,
    comp_names: HashMap<(u32, bool), String>,
    row_names: HashMap<(u32, bool), String>,
    grade_names: HashMap<u32, String>,
    mu_binders: Vec<Id>,
    mu_names: HashMap<Id, String>,
}

impl SchemeRenderer<'_> {
    fn fmt_node(&self, id: Id, open: &mut Vec<Id>) -> String {
        if let Some(&binder) = self
            .mu_binders
            .iter()
            .find(|&&m| nodes_bisim(self.nodes, id, m, &mut HashSet::new()))
        {
            let name = &self.mu_names[&binder];
            if open.contains(&binder) {
                return name.clone();
            }
            open.push(binder);
            let body = self.fmt_shape(binder, open);
            open.pop();
            return format!("μ{name}. {body}");
        }
        self.fmt_shape(id, open)
    }

    fn fmt_shape(&self, id: Id, open: &mut Vec<Id>) -> String {
        match &self.nodes[id].shape {
            Shape::Unit => "Unit".into(),
            Shape::Bytes => "Bytes".into(),
            Shape::Bool => "Bool".into(),
            Shape::Int => "Integer".into(),
            Shape::Float => "Float".into(),
            Shape::String => "String".into(),
            Shape::List(a) => format!("[{}]", self.fmt_node(*a, open)),
            Shape::Map(a) => format!("Map {}", self.fmt_node(*a, open)),
            Shape::Handle(g, a) => {
                let producer = self.fmt_producer(*g, *a, open);
                if producer.contains(' ') {
                    format!("Handle ({producer})")
                } else {
                    format!("Handle {producer}")
                }
            }
            Shape::Record(fields) => format!("[{}]", self.fmt_fields(fields, false, open)),
            Shape::Variant(fields) => format!("[{}]", self.fmt_fields(fields, true, open)),
            Shape::Thunk(c) => format!("{{{}}}", self.fmt_node(*c, open)),
            Shape::Free { var, weak, .. } => self
                .ty_names
                .get(&(*var, *weak))
                .cloned()
                .unwrap_or_else(|| "_".into()),
            Shape::Return(g, a) => self.fmt_producer(*g, *a, open),
            Shape::Fun(a, b) => {
                format!("{} → {}", self.fmt_node(*a, open), self.fmt_node(*b, open))
            }
            Shape::FreeComp { var, weak } => self
                .comp_names
                .get(&(*var, *weak))
                .cloned()
                .unwrap_or_else(|| "_".into()),
        }
    }

    fn fmt_producer(&self, grade: GradeShape, payload: Id, open: &mut Vec<Id>) -> String {
        match grade {
            GradeShape::Output => "Command".into(),
            GradeShape::Value => format!("Returns {}", self.fmt_node(payload, open)),
            GradeShape::Free(_) if shape_excludes_unit(self.nodes, payload) => {
                format!("Returns {}", self.fmt_node(payload, open))
            }
            GradeShape::Free(g) => {
                let name = self.grade_names.get(&g).map_or("_", String::as_str);
                format!("Command[{name}] {}", self.fmt_node(payload, open))
            }
        }
    }

    fn fmt_fields(&self, fields: &Fields, variant: bool, open: &mut Vec<Id>) -> String {
        let sep = if variant { " | " } else { ", " };
        let mut sigil_buf = [0u8; 4];
        let sigil = if variant {
            TAG_PREFIX.encode_utf8(&mut sigil_buf)
        } else {
            ""
        };
        let mut seen = HashSet::new();
        let parts: Vec<String> = fields
            .labels
            .iter()
            .filter(|(label, _)| seen.insert(label.as_str()))
            .map(|(label, ty)| format!("{sigil}{label}: {}", self.fmt_node(*ty, open)))
            .collect();
        let tail = match fields.tail {
            Tail::Closed => None,
            Tail::Open { var, weak, .. } => Some(match self.row_names.get(&(var, weak)) {
                Some(name) => format!("{sigil}...{name}"),
                None => format!("{sigil}..."),
            }),
        };
        join_row(&parts, tail, sep)
    }
}

fn render_scheme(scheme: &Scheme) -> String {
    if scheme.root >= scheme.nodes.len() {
        return "<invalid scheme>".into();
    }
    let start = match scheme.nodes[scheme.root].shape {
        Shape::Thunk(c) => c,
        _ => scheme.root,
    };

    let mut scan = Scan {
        nodes: &scheme.nodes,
        visited: vec![false; scheme.nodes.len()],
        on_stack: vec![false; scheme.nodes.len()],
        forall_tys: BTreeMap::new(),
        forall_comps: BTreeSet::new(),
        forall_rows: BTreeMap::new(),
        visible_grades: BTreeSet::new(),
        ty_mus: Vec::new(),
        comp_mus: Vec::new(),
    };
    scan.dfs(start);

    let mut ty_names = HashMap::new();
    let mut comp_names = HashMap::new();
    let mut row_names = HashMap::new();
    let mut grade_names = HashMap::new();
    let mut mu_binders = Vec::new();
    let mut mu_names = HashMap::new();

    let mut ty_idx = 0;
    for &v in scan.forall_tys.keys() {
        ty_names.insert((v, false), pick(TY_LETTERS, ty_idx));
        ty_idx += 1;
    }
    for &id in &scan.ty_mus {
        mu_names.insert(id, pick(TY_LETTERS, ty_idx));
        ty_idx += 1;
        mu_binders.push(id);
    }

    let mut comp_idx = 0;
    for &v in &scan.forall_comps {
        comp_names.insert((v, false), pick(COMP_LETTERS, comp_idx));
        comp_idx += 1;
    }
    for &id in &scan.comp_mus {
        mu_names.insert(id, pick(COMP_LETTERS, comp_idx));
        comp_idx += 1;
        mu_binders.push(id);
    }

    let mut row_idx = 0;
    for &v in scan.forall_rows.keys() {
        row_names.insert((v, false), pick(ROW_LETTERS, row_idx));
        row_idx += 1;
    }

    for (idx, &v) in scan.visible_grades.iter().enumerate() {
        grade_names.insert(v, pick(GRADE_LETTERS, idx));
    }

    // Weak variables are named after quantified and cyclic binders, prefixed
    // with `_`: each is one type for the whole unit, not a binder.
    for var in scheme.weak() {
        match var {
            Var::Ty(v) => {
                ty_names.insert((v.0, true), format!("_{}", pick(TY_LETTERS, ty_idx)));
                ty_idx += 1;
            }
            Var::Comp(v) => {
                comp_names.insert((v.0, true), format!("_{}", pick(COMP_LETTERS, comp_idx)));
                comp_idx += 1;
            }
            Var::Row(v) => {
                row_names.insert((v.0, true), format!("_{}", pick(ROW_LETTERS, row_idx)));
                row_idx += 1;
            }
            Var::Grade(_) => {}
        }
    }

    let quant_parts: Vec<String> = scan
        .forall_tys
        .iter()
        .map(|(&v, &kind)| {
            let name = &ty_names[&(v, false)];
            if kind == Kind::Any {
                name.clone()
            } else {
                format!("{name}:{kind}")
            }
        })
        .chain(
            scan.forall_comps
                .iter()
                .map(|&v| comp_names[&(v, false)].clone()),
        )
        .chain(scan.visible_grades.iter().map(|&v| grade_names[&v].clone()))
        .chain(scan.forall_rows.iter().map(|(&v, &deep)| {
            let name = &row_names[&(v, false)];
            if deep {
                format!("{name}^d")
            } else {
                name.clone()
            }
        }))
        .collect();

    let prefix = if quant_parts.is_empty() {
        String::new()
    } else {
        format!("∀{}. ", quant_parts.join(" "))
    };

    let renderer = SchemeRenderer {
        nodes: &scheme.nodes,
        ty_names,
        comp_names,
        row_names,
        grade_names,
        mu_binders,
        mu_names,
    };
    let body = renderer.fmt_node(start, &mut Vec::new());

    format!("{prefix}{body}")
}

#[cfg(test)]
mod tests {
    use super::super::closed_record;
    use super::*;

    fn scheme(shapes: Vec<Shape>, root: Id) -> Scheme {
        Scheme::new(
            shapes
                .into_iter()
                .map(|shape| Node {
                    shape,
                    witness: None,
                })
                .collect(),
            root,
        )
    }

    #[test]
    fn fmt_scheme_binds_cyclic_comp_roots_by_mu() {
        let s = scheme(
            vec![
                Shape::Thunk(1),
                Shape::Return(GradeShape::Value, 2),
                Shape::List(0),
            ],
            0,
        );
        assert_eq!(s.to_string(), "μϕ. Returns [{ϕ}]");
    }

    #[test]
    fn a_node_unrolled_below_its_root_prints_as_the_root() {
        let mut shapes: Vec<Shape> = (1..=9).map(Shape::List).collect();
        shapes.push(Shape::List(9));
        let s = scheme(shapes, 0);
        assert_eq!(s.to_string(), "μα. [α]");
    }

    #[test]
    fn fmt_scheme_names_a_weak_residual_after_the_binders() {
        let s = scheme(
            vec![
                Shape::Record(Fields {
                    labels: vec![("a".into(), 1), ("b".into(), 2)],
                    tail: Tail::Closed,
                }),
                Shape::Free {
                    var: 3,
                    kind: Kind::Any,
                    weak: false,
                },
                Shape::Free {
                    var: 4,
                    kind: Kind::Any,
                    weak: true,
                },
            ],
            0,
        );
        assert_eq!(s.to_string(), "∀α. [a: α, b: _β]");
    }

    #[test]
    fn fmt_scheme_orders_quantifiers_hides_excluded_grades_and_prints_variants() {
        // ∀α:comparable β ν ρ^d. [`tag: α | `...ρ] → Command[ν] β
        // plus a hidden grade on Returns α (comparable excludes Unit).
        let s = scheme(
            vec![
                Shape::Thunk(1),
                Shape::Fun(2, 3),
                Shape::Variant(Fields {
                    labels: vec![("tag".into(), 4)],
                    tail: Tail::Open {
                        var: 0,
                        deep: true,
                        weak: false,
                    },
                }),
                Shape::Fun(5, 6),
                Shape::Free {
                    var: 1,
                    kind: Kind::Comparable,
                    weak: false,
                },
                Shape::Handle(GradeShape::Free(0), 4),
                Shape::Return(GradeShape::Free(1), 7),
                Shape::Free {
                    var: 2,
                    kind: Kind::Any,
                    weak: false,
                },
            ],
            0,
        );
        assert_eq!(
            s.to_string(),
            "∀α:comparable β ν ρ^d. [`tag: α | `...ρ] → Handle (Returns α) → Command[ν] β"
        );
    }

    #[test]
    fn absorb_preserves_preorder_on_shared_dag() {
        let d40 = (0..40).fold(Ty::var(TyVar(0)), |t, _| {
            closed_record(&[("a", t.clone()), ("b", t)])
        });
        let ty = closed_record(&[("first", d40), ("second", Ty::var(TyVar(1)))]);
        let ctx = FmtCtx::for_value_types(&[&ty]);
        assert_eq!(ctx.ty_names.get(&TyVar(0)).map(String::as_str), Some("α"));
        assert_eq!(ctx.ty_names.get(&TyVar(1)).map(String::as_str), Some("β"));
    }
}
