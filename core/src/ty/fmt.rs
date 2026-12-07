//! Rendering type graphs as text, for error messages and `:type` output.
//!
//! One renderer, over [`Nodes`]: a scheme prints with its `∀` prefix, and a
//! diagnostic prints the types it shows side by side from one snapshot, so a
//! variable they share is one node and gets one name.  Names are minted in
//! order of appearance; a cycle prints as a `μ` binder.

use super::scheme::Scheme;
use super::site::{CompIx, CompShape, Fields, GradeShape, Ix, Nodes, Tail, ValIx, ValShape};
use super::{CompTyVar, GradeVar, Head, Kind, RowVar, TAG_PREFIX, TyVar, Var, on_graph_stack};
use std::collections::{HashMap, HashSet};
use std::fmt;

// One alphabet per sort of variable, kept disjoint so a letter alone tells
// the reader which sort it names.
const ALPHABETS: [&[&str]; 4] = [
    &["α", "β", "γ", "δ", "ε", "ζ", "η", "θ", "ι", "κ"],
    &["ϕ", "χ", "ψ", "ω"],
    &["ρ", "σ", "τ", "υ"],
    &["ν", "ξ", "ο", "π"],
];
const TY: usize = 0;
const COMP: usize = 1;

/// The index of `var`'s alphabet in [`ALPHABETS`].
const fn alphabet(var: Var) -> usize {
    match var {
        Var::Ty(_) => TY,
        Var::Comp(_) => COMP,
        Var::Row(_) => 2,
        Var::Grade(_) => 3,
    }
}

/// An alphabet's letters, then the same again with a round number.
fn letters(alphabet: &'static [&'static str]) -> impl Iterator<Item = String> {
    (0..).map(move |i: usize| match i / alphabet.len() {
        0 => alphabet[i].to_owned(),
        round => format!("{}{round}", alphabet[i % alphabet.len()]),
    })
}

/// The labels a row shows: each name once, at its first occurrence.
fn shown_labels(fields: &Fields) -> impl Iterator<Item = &(String, ValIx)> {
    let mut seen = HashSet::new();
    fields
        .labels
        .iter()
        .filter(move |(label, _)| seen.insert(label.as_str()))
}

/// Whether `id` can never be `Unit`, which hides a free grade over it.
fn excludes_unit(nodes: &Nodes, id: ValIx) -> bool {
    match nodes[id].shape {
        ValShape::Unit => false,
        ValShape::Free { kind, .. } => !kind.admits(Head::Unit),
        ValShape::Bytes
        | ValShape::Bool
        | ValShape::Int
        | ValShape::Float
        | ValShape::String
        | ValShape::List(_)
        | ValShape::Map(_)
        | ValShape::Handle(..)
        | ValShape::Record(_)
        | ValShape::Variant(_)
        | ValShape::Thunk(_) => true,
    }
}

/// A variable met by the scan, with what its `∀` binder says of it.
struct Met {
    var: Var,
    weak: bool,
    /// A kind (`:comparable`) or depth (`^d`), as the prefix writes it.
    annotation: String,
}

/// One walk in printing order: the variables in order of appearance, and
/// the nodes a cycle returns to.
struct Scan<'a> {
    nodes: &'a Nodes,
    visited: Vec<bool>,
    on_stack: Vec<bool>,
    seen: HashSet<Var>,
    met: Vec<Met>,
    mus: Vec<Ix>,
}

impl<'a> Scan<'a> {
    fn new(nodes: &'a Nodes, roots: &[Ix]) -> Self {
        let mut scan = Self {
            nodes,
            visited: vec![false; nodes.size()],
            on_stack: vec![false; nodes.size()],
            seen: HashSet::new(),
            met: Vec::new(),
            mus: Vec::new(),
        };
        for &root in roots {
            scan.edge(root);
        }
        scan
    }

    fn meet(&mut self, var: Var, weak: bool, annotation: String) {
        if self.seen.insert(var) {
            self.met.push(Met {
                var,
                weak,
                annotation,
            });
        }
    }

    fn grade(&mut self, grade: GradeShape, payload: ValIx) {
        if let GradeShape::Free(var) = grade
            && !excludes_unit(self.nodes, payload)
        {
            self.meet(Var::Grade(GradeVar(var)), false, String::new());
        }
    }

    fn edge(&mut self, target: Ix) {
        let at = self.nodes.dense(target);
        if self.on_stack[at] {
            self.back_edge(target);
        } else if !self.visited[at] {
            on_graph_stack(|| self.dfs(target));
        }
    }

    /// Visits `ix`, following a curried arrow's tail by a loop: it is width.
    fn dfs(&mut self, ix: Ix) {
        let nodes = self.nodes;
        let mut spine = Vec::new();
        let mut next = Some(ix);
        while let Some(ix) = next.take() {
            let at = nodes.dense(ix);
            self.visited[at] = true;
            self.on_stack[at] = true;
            spine.push(at);
            match ix {
                Ix::Val(v) => match &nodes[v].shape {
                    ValShape::Free { var, kind, weak } => {
                        let annotation = if *kind == Kind::Any {
                            String::new()
                        } else {
                            format!(":{kind}")
                        };
                        self.meet(Var::Ty(TyVar(*var)), *weak, annotation);
                    }
                    ValShape::List(a) | ValShape::Map(a) => self.edge(Ix::Val(*a)),
                    ValShape::Handle(g, a) => {
                        self.grade(*g, *a);
                        self.edge(Ix::Val(*a));
                    }
                    ValShape::Record(fields) | ValShape::Variant(fields) => {
                        for &(_, field) in shown_labels(fields) {
                            self.edge(Ix::Val(field));
                        }
                        if let Tail::Open { var, deep, weak } = fields.tail {
                            let annotation = if deep { "^d" } else { "" };
                            self.meet(Var::Row(RowVar(var)), weak, annotation.into());
                        }
                    }
                    ValShape::Thunk(c) => self.edge(Ix::Comp(*c)),
                    ValShape::Unit
                    | ValShape::Bytes
                    | ValShape::Bool
                    | ValShape::Int
                    | ValShape::Float
                    | ValShape::String => {}
                },
                Ix::Comp(c) => match nodes[c].shape {
                    CompShape::Free { var, weak } => {
                        self.meet(Var::Comp(CompTyVar(var)), weak, String::new());
                    }
                    CompShape::Return(g, a) => {
                        self.grade(g, a);
                        self.edge(Ix::Val(a));
                    }
                    CompShape::Fun(a, rest) => {
                        self.edge(Ix::Val(a));
                        let tail = Ix::Comp(rest);
                        let at = nodes.dense(tail);
                        if self.on_stack[at] || self.visited[at] {
                            self.edge(tail);
                        } else {
                            next = Some(tail);
                        }
                    }
                },
            }
        }
        for at in spine {
            self.on_stack[at] = false;
        }
    }

    fn back_edge(&mut self, target: Ix) {
        let nodes = self.nodes;
        // A back-edge onto a `Thunk(c)` whose body `c` is on the stack binds
        // `c` as a computation `μϕ`, keeping CBPV thunk cycles crisp
        // (`μϕ. Returns [{ϕ}]`).
        let binder = match target {
            Ix::Val(v) => match nodes[v].shape {
                ValShape::Thunk(c) if self.on_stack[nodes.dense(Ix::Comp(c))] => Ix::Comp(c),
                _ => target,
            },
            Ix::Comp(_) => target,
        };
        if !self.mus.iter().any(|&m| nodes.bisimilar(binder, m)) {
            self.mus.push(binder);
        }
    }
}

/// Whether names are minted for a scheme, whose weak variables are named
/// after its binders and marked `_`, or for a diagnostic, which names every
/// variable alike.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Scheme,
    Diagnostic,
}

struct Renderer<'a> {
    nodes: &'a Nodes,
    names: HashMap<Var, String>,
    mus: Vec<(Ix, String)>,
    /// Each node's cycle in `mus`, by its dense index, found once.
    unrolls: Vec<Option<usize>>,
}

impl<'a> Renderer<'a> {
    fn new(scan: &Scan<'a>, mode: Mode) -> Self {
        let mut alphabets = ALPHABETS.map(letters);
        let mut mint = |alphabet: usize| {
            alphabets[alphabet]
                .next()
                .expect("an alphabet never runs out")
        };
        let marked = |met: &Met| mode == Mode::Scheme && met.weak;
        let mut names: HashMap<Var, String> = (scan.met.iter())
            .filter(|met| !marked(met))
            .map(|met| (met.var, mint(alphabet(met.var))))
            .collect();
        let mus = (scan.mus.iter())
            .map(|&binder| {
                let sort = match binder {
                    Ix::Val(_) => TY,
                    Ix::Comp(_) => COMP,
                };
                (binder, mint(sort))
            })
            .collect();
        for met in scan.met.iter().filter(|met| marked(met)) {
            names.insert(met.var, format!("_{}", mint(alphabet(met.var))));
        }
        let nodes = scan.nodes;
        let unrolls = (nodes.nodes())
            .map(|ix| scan.mus.iter().position(|&m| nodes.bisimilar(ix, m)))
            .collect();
        Self {
            nodes,
            names,
            mus,
            unrolls,
        }
    }

    /// The cycle `ix` unrolls, so an unrolled node prints as its binder.
    fn binder(&self, ix: Ix) -> Option<&(Ix, String)> {
        self.unrolls[self.nodes.dense(ix)].map(|m| &self.mus[m])
    }

    fn node(&self, ix: Ix, open: &mut Vec<Ix>) -> String {
        on_graph_stack(|| {
            let Some((binder, name)) = self.binder(ix) else {
                return self.shape(ix, open);
            };
            if open.contains(binder) {
                return name.clone();
            }
            open.push(*binder);
            let body = self.shape(*binder, open);
            open.pop();
            format!("μ{name}. {body}")
        })
    }

    fn val(&self, id: ValIx, open: &mut Vec<Ix>) -> String {
        self.node(Ix::Val(id), open)
    }

    fn shape(&self, ix: Ix, open: &mut Vec<Ix>) -> String {
        match ix {
            Ix::Val(v) => match &self.nodes[v].shape {
                ValShape::Unit => "Unit".into(),
                ValShape::Bytes => "Bytes".into(),
                ValShape::Bool => "Bool".into(),
                ValShape::Int => "Integer".into(),
                ValShape::Float => "Float".into(),
                ValShape::String => "String".into(),
                ValShape::List(a) => format!("[{}]", self.val(*a, open)),
                ValShape::Map(a) => format!("Map {}", self.val(*a, open)),
                ValShape::Handle(g, a) => {
                    let producer = self.producer(*g, *a, open);
                    if producer.contains(' ') {
                        format!("Handle ({producer})")
                    } else {
                        format!("Handle {producer}")
                    }
                }
                ValShape::Record(fields) => format!("[{}]", self.fields(fields, false, open)),
                ValShape::Variant(fields) => format!("[{}]", self.fields(fields, true, open)),
                ValShape::Thunk(c) => format!("{{{}}}", self.node(Ix::Comp(*c), open)),
                ValShape::Free { var, .. } => self.names[&Var::Ty(TyVar(*var))].clone(),
            },
            Ix::Comp(c) => match self.nodes[c].shape {
                CompShape::Return(g, a) => self.producer(g, a, open),
                CompShape::Fun(..) => self.arrows(c, open),
                CompShape::Free { var, .. } => self.names[&Var::Comp(CompTyVar(var))].clone(),
            },
        }
    }

    /// A curried arrow's spine, by a loop: its tail is width.
    fn arrows(&self, mut at: CompIx, open: &mut Vec<Ix>) -> String {
        let mut parts = Vec::new();
        loop {
            let CompShape::Fun(domain, rest) = self.nodes[at].shape else {
                parts.push(self.shape(Ix::Comp(at), open));
                break;
            };
            // A `μ` reaches as far right as it can, so a domain's is bracketed.
            let bracket = self
                .binder(Ix::Val(domain))
                .is_some_and(|(m, _)| !open.contains(m));
            let shown = self.val(domain, open);
            parts.push(if bracket { format!("({shown})") } else { shown });
            if self.binder(Ix::Comp(rest)).is_some() {
                parts.push(self.node(Ix::Comp(rest), open));
                break;
            }
            at = rest;
        }
        parts.join(" → ")
    }

    /// An `F` under its grade: what a `Return` prints as, and what a handle holds.
    fn producer(&self, grade: GradeShape, payload: ValIx, open: &mut Vec<Ix>) -> String {
        match grade {
            GradeShape::Output => "Command".into(),
            GradeShape::Value => format!("Returns {}", self.val(payload, open)),
            GradeShape::Free(_) if excludes_unit(self.nodes, payload) => {
                format!("Returns {}", self.val(payload, open))
            }
            GradeShape::Free(var) => format!(
                "Command[{}] {}",
                self.names[&Var::Grade(GradeVar(var))],
                self.val(payload, open)
            ),
        }
    }

    fn fields(&self, fields: &Fields, variant: bool, open: &mut Vec<Ix>) -> String {
        let (sep, sigil) = if variant {
            (" | ", TAG_PREFIX.to_string())
        } else {
            (", ", String::new())
        };
        let parts = shown_labels(fields)
            .map(|(label, ty)| format!("{sigil}{label}: {}", self.val(*ty, open)));
        let tail = match fields.tail {
            Tail::Closed => None,
            Tail::Open { var, .. } => {
                Some(format!("{sigil}...{}", self.names[&Var::Row(RowVar(var))]))
            }
        };
        parts.chain(tail).collect::<Vec<_>>().join(sep)
    }
}

/// The types at `roots` as a diagnostic shows them side by side: a variable
/// they share prints with one name in each.
pub(crate) fn show<const N: usize>(nodes: &Nodes, roots: [Ix; N]) -> [String; N] {
    let renderer = Renderer::new(&Scan::new(nodes, &roots), Mode::Diagnostic);
    roots.map(|root| renderer.node(root, &mut Vec::new()))
}

/// A scheme with its `∀` prefix; the outer `Thunk` is stripped, so a command
/// reads `Command`, not `{Command}`.
impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let root = self.root();
        let start = match self[root].shape {
            ValShape::Thunk(c) => Ix::Comp(c),
            _ => Ix::Val(root),
        };
        let scan = Scan::new(self, &[start]);
        let renderer = Renderer::new(&scan, Mode::Scheme);
        let sort = |var: &Var| match var {
            Var::Ty(_) => 0,
            Var::Comp(_) => 1,
            Var::Grade(_) => 2,
            Var::Row(_) => 3,
        };
        let mut binders: Vec<&Met> = scan.met.iter().filter(|met| !met.weak).collect();
        binders.sort_by_key(|met| sort(&met.var));
        if !binders.is_empty() {
            let prefix: Vec<String> = binders
                .iter()
                .map(|met| format!("{}{}", renderer.names[&met.var], met.annotation))
                .collect();
            write!(f, "∀{}. ", prefix.join(" "))?;
        }
        f.write_str(&renderer.node(start, &mut Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::site::{Graph, Node, RawGraph};
    use super::*;

    fn scheme(vals: Vec<ValShape>, comps: Vec<CompShape>) -> Scheme {
        fn node<S>(shape: S) -> Node<S> {
            Node {
                shape,
                witness: None,
            }
        }
        Scheme::new(RawGraph {
            vals: vals.into_iter().map(node).collect(),
            comps: comps.into_iter().map(node).collect(),
            root: ValIx(0),
        })
        .expect("a well-formed graph")
    }

    fn free(var: u32, kind: Kind, weak: bool) -> ValShape {
        ValShape::Free { var, kind, weak }
    }

    #[test]
    fn fmt_scheme_binds_cyclic_comp_roots_by_mu() {
        let s = scheme(
            vec![ValShape::Thunk(CompIx(0)), ValShape::List(ValIx(0))],
            vec![CompShape::Return(GradeShape::Value, ValIx(1))],
        );
        assert_eq!(s.to_string(), "μϕ. Returns [{ϕ}]");
    }

    #[test]
    fn a_node_unrolled_below_its_root_prints_as_the_root() {
        let mut vals: Vec<ValShape> = (1..=9).map(|i| ValShape::List(ValIx(i))).collect();
        vals.push(ValShape::List(ValIx(9)));
        assert_eq!(scheme(vals, Vec::new()).to_string(), "μα. [α]");
    }

    #[test]
    fn fmt_scheme_names_a_weak_residual_after_the_binders() {
        let s = scheme(
            vec![
                ValShape::Record(Fields {
                    labels: vec![("a".into(), ValIx(1)), ("b".into(), ValIx(2))],
                    tail: Tail::Closed,
                }),
                free(3, Kind::Any, false),
                free(4, Kind::Any, true),
            ],
            Vec::new(),
        );
        assert_eq!(s.to_string(), "∀α. [a: α, b: _β]");
    }

    #[test]
    fn fmt_scheme_orders_quantifiers_hides_excluded_grades_and_prints_variants() {
        // ∀α:comparable β ν ρ^d. [`tag: α | `...ρ] → Command[ν] β
        // plus a hidden grade on Returns α (comparable excludes Unit).
        let s = scheme(
            vec![
                ValShape::Thunk(CompIx(0)),
                ValShape::Variant(Fields {
                    labels: vec![("tag".into(), ValIx(2))],
                    tail: Tail::Open {
                        var: 0,
                        deep: true,
                        weak: false,
                    },
                }),
                free(1, Kind::Comparable, false),
                ValShape::Handle(GradeShape::Free(0), ValIx(2)),
                free(2, Kind::Any, false),
            ],
            vec![
                CompShape::Fun(ValIx(1), CompIx(1)),
                CompShape::Fun(ValIx(3), CompIx(2)),
                CompShape::Return(GradeShape::Free(1), ValIx(4)),
            ],
        );
        assert_eq!(
            s.to_string(),
            "∀α:comparable β ν ρ^d. [`tag: α | `...ρ] → Handle (Returns α) → Command[ν] β"
        );
    }

    #[test]
    fn letters_follow_order_of_appearance_not_variable_ids() {
        // ∀α β. [α] → [β] → Returns [β], written with β's id below α's.
        let s = scheme(
            vec![
                ValShape::Thunk(CompIx(0)),
                ValShape::List(ValIx(2)),
                free(9, Kind::Any, false),
                ValShape::List(ValIx(4)),
                free(1, Kind::Any, false),
            ],
            vec![
                CompShape::Fun(ValIx(1), CompIx(1)),
                CompShape::Fun(ValIx(3), CompIx(2)),
                CompShape::Return(GradeShape::Value, ValIx(3)),
            ],
        );
        assert_eq!(s.to_string(), "∀α β. [α] → [β] → Returns [β]");
    }

    #[test]
    fn a_cycle_in_an_arrows_domain_is_bracketed() {
        let s = scheme(
            vec![
                ValShape::Thunk(CompIx(0)),
                ValShape::List(ValIx(1)),
                ValShape::Int,
            ],
            vec![
                CompShape::Fun(ValIx(1), CompIx(1)),
                CompShape::Return(GradeShape::Value, ValIx(2)),
            ],
        );
        assert_eq!(s.to_string(), "(μα. [α]) → Returns Integer");
    }

    #[test]
    fn a_diagnostic_names_shared_variables_once_and_cycles_by_mu() {
        let graph = Graph::new(RawGraph {
            vals: [
                ValShape::List(ValIx(2)),
                ValShape::Record(Fields {
                    labels: vec![("a".into(), ValIx(2)), ("b".into(), ValIx(3))],
                    tail: Tail::Closed,
                }),
                free(5, Kind::Any, true),
                ValShape::List(ValIx(3)),
            ]
            .into_iter()
            .map(|shape| Node {
                shape,
                witness: None,
            })
            .collect(),
            comps: Vec::new(),
            root: [ValIx(0), ValIx(1)],
        })
        .expect("a well-formed graph");
        assert_eq!(
            show(&graph, graph.root().map(Ix::Val)),
            ["[α]".to_owned(), "[a: α, b: μβ. [β]]".to_owned()]
        );
    }

    #[test]
    fn a_wide_function_renders_without_recursing_along_its_spine() {
        let n = 5000;
        let mut comps: Vec<_> = (0..n)
            .map(|i| CompShape::Fun(ValIx(1), CompIx(i + 1)))
            .collect();
        comps.push(CompShape::Return(GradeShape::Value, ValIx(1)));
        let shown = scheme(vec![ValShape::Thunk(CompIx(0)), ValShape::Int], comps).to_string();
        assert_eq!(shown.matches("Integer").count(), n + 1);
    }
}
