//! Frozen type graphs: the node language of [`Site`] and [`crate::ty::Scheme`].
//!
//! Values and computations live in two node arrays under distinct index types,
//! so no edge can name a node of the wrong sort.  [`Graph::new`] is the only
//! way to build a [`Graph`]; past it, walkers index unchecked.  A graph's
//! height is unbounded, so a walker that recurses along it runs
//! [`on_graph_stack`].
//!
//! No `ValClos` or unifier lives here; runtime admission walks [`Site`] in
//! `shell::runtime::admit`.

use super::{CompTyVar, GradeVar, Head, RowVar, TyVar, Var};
use crate::fact::{
    DanglingNode, DecodeCause, DecodeFailure, NodeSort, UnguardedCycle, VarSort, VariableConflict,
};
use crate::source::Span;
use crate::sync::LockExt as _;
use crate::ty::Kind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::{Deref, Index};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// The nesting ceiling of a structure the unifier binds a variable to.  A
/// type may stack several such bindings, so no graph is bounded by it.
pub(crate) const MAX_UNIFY_DEPTH: u32 = 512;

/// Runs `walk`, which recurses along a graph's height, on a stack grown as it
/// needs.
pub(crate) fn on_graph_stack<T>(walk: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, walk)
}

/// The index of a value node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ValIx(pub(crate) usize);

/// The index of a computation node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CompIx(pub(crate) usize);

/// A node of either sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ix {
    Val(ValIx),
    Comp(CompIx),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node<S> {
    pub(crate) shape: S,
    /// The use that imposed this structure, or this kind.
    pub(crate) witness: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValShape {
    Unit,
    Bytes,
    Bool,
    Int,
    Float,
    String,
    List(ValIx),
    Map(ValIx),
    Handle(GradeShape, ValIx),
    Record(Fields),
    Variant(Fields),
    Thunk(CompIx),
    Free { var: u32, kind: Kind, weak: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompShape {
    Return(GradeShape, ValIx),
    Fun(ValIx, CompIx),
    Free { var: u32, weak: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GradeShape {
    Value,
    Output,
    /// Always quantified, weak or not: its payload admits `Unit`, where
    /// either grade is sound, so each use may choose its own.
    Free(u32),
}

/// A row's labels in spine order, and how it ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    pub(crate) labels: Vec<(String, ValIx)>,
    pub(crate) tail: Tail,
}

impl Fields {
    /// Distinct label names in spine order.
    pub(crate) fn unique_names(&self) -> Vec<String> {
        let mut seen = HashSet::with_capacity(self.labels.len());
        self.labels
            .iter()
            .filter(|(name, _)| seen.insert(name.as_str()))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tail {
    Closed,
    Open { var: u32, deep: bool, weak: bool },
}

/// A node's direct edges: at most two, then a row's labels.
type Edges<'a> = (Option<Ix>, Option<Ix>, &'a [(String, ValIx)]);

fn children(edges: Edges<'_>) -> impl Iterator<Item = Ix> + '_ {
    let (first, second, labels) = edges;
    first
        .into_iter()
        .chain(second)
        .chain(labels.iter().map(|&(_, child)| Ix::Val(child)))
}

impl ValShape {
    fn edges(&self) -> Edges<'_> {
        match self {
            Self::Unit
            | Self::Bytes
            | Self::Bool
            | Self::Int
            | Self::Float
            | Self::String
            | Self::Free { .. } => (None, None, &[]),
            Self::List(a) | Self::Map(a) | Self::Handle(_, a) => (Some(Ix::Val(*a)), None, &[]),
            Self::Thunk(c) => (Some(Ix::Comp(*c)), None, &[]),
            Self::Record(fields) | Self::Variant(fields) => (None, None, &fields.labels),
        }
    }

    pub(crate) const fn head(&self) -> Option<Head> {
        Some(match self {
            Self::Unit => Head::Unit,
            Self::Bytes => Head::Bytes,
            Self::Bool => Head::Bool,
            Self::Int => Head::Int,
            Self::Float => Head::Float,
            Self::String => Head::String,
            Self::List(_) => Head::List,
            Self::Map(_) => Head::Map,
            Self::Handle(..) => Head::Handle,
            Self::Record(_) => Head::Record,
            Self::Variant(_) => Head::Variant,
            Self::Thunk(_) => Head::Thunk,
            Self::Free { .. } => return None,
        })
    }

    pub(crate) fn excludes_unit(&self) -> bool {
        match *self {
            Self::Free { kind, .. } => !kind.admits(Head::Unit),
            ref shape => shape.head() != Some(Head::Unit),
        }
    }

    /// Whether this node is data, which every type cycle passes through.
    const fn is_data(&self) -> bool {
        matches!(
            self.head(),
            Some(Head::List | Head::Map | Head::Record | Head::Variant)
        )
    }
}

impl CompShape {
    const fn edges(&self) -> Edges<'static> {
        match *self {
            Self::Return(_, a) => (Some(Ix::Val(a)), None, &[]),
            Self::Fun(a, b) => (Some(Ix::Val(a)), Some(Ix::Comp(b)), &[]),
            Self::Free { .. } => (None, None, &[]),
        }
    }
}

impl GradeShape {
    const fn var(self) -> Option<Var> {
        match self {
            Self::Value | Self::Output => None,
            Self::Free(var) => Some(Var::Grade(GradeVar(var))),
        }
    }
}

impl Tail {
    const fn var(self) -> Option<(Var, bool)> {
        match self {
            Self::Closed => None,
            Self::Open { var, weak, .. } => Some((Var::Row(RowVar(var)), weak)),
        }
    }
}

/// A type graph before [`Graph::new`] checks it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawGraph<R = ValIx> {
    pub(crate) vals: Vec<Node<ValShape>>,
    pub(crate) comps: Vec<Node<CompShape>>,
    pub(crate) root: R,
}

/// Where a graph is entered: a scheme or a site at one value, a diagnostic
/// at each type it shows side by side.
pub trait Roots: Copy {
    fn each(self) -> impl Iterator<Item = Ix>;
}

impl Roots for ValIx {
    fn each(self) -> impl Iterator<Item = Ix> {
        std::iter::once(Ix::Val(self))
    }
}

impl<I: Copy + Into<Ix>, const N: usize> Roots for [I; N] {
    fn each(self) -> impl Iterator<Item = Ix> {
        self.into_iter().map(Into::into)
    }
}

impl From<ValIx> for Ix {
    fn from(ix: ValIx) -> Self {
        Self::Val(ix)
    }
}

impl From<CompIx> for Ix {
    fn from(ix: CompIx) -> Self {
        Self::Comp(ix)
    }
}

/// The nodes of a checked graph: every index in bounds, every cycle through
/// data, and every variable described once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nodes {
    vals: Vec<Node<ValShape>>,
    comps: Vec<Node<CompShape>>,
}

/// Checked nodes entered at `R`; a [`crate::ty::Scheme`] or [`Site`] is
/// entered at one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph<R = ValIx> {
    nodes: Nodes,
    root: R,
}

impl<R> Deref for Graph<R> {
    type Target = Nodes;

    fn deref(&self) -> &Nodes {
        &self.nodes
    }
}

impl Index<ValIx> for Nodes {
    type Output = Node<ValShape>;

    fn index(&self, ix: ValIx) -> &Node<ValShape> {
        &self.vals[ix.0]
    }
}

impl Index<CompIx> for Nodes {
    type Output = Node<CompShape>;

    fn index(&self, ix: CompIx) -> &Node<CompShape> {
        &self.comps[ix.0]
    }
}

impl<R: Roots> Graph<R> {
    /// # Errors
    /// The first index out of bounds, variable described twice, or cycle
    /// through no data.
    pub(crate) fn new(raw: RawGraph<R>) -> Result<Self, DecodeFailure> {
        check_bounds(&raw)?;
        let graph = Self {
            nodes: Nodes {
                vals: raw.vals,
                comps: raw.comps,
            },
            root: raw.root,
        };
        graph.check_vars()?;
        graph.check_guarded()?;
        Ok(graph)
    }

    pub(crate) const fn root(&self) -> R {
        self.root
    }

    /// The same nodes entered at `pick(roots)`, which must name nodes of
    /// this graph.
    pub(crate) fn reroot<S: Roots>(self, pick: impl FnOnce(R) -> S) -> Graph<S> {
        let root = pick(self.root);
        assert!(
            root.each().all(|ix| match ix {
                Ix::Val(v) => v.0 < self.nodes.vals.len(),
                Ix::Comp(c) => c.0 < self.nodes.comps.len(),
            }),
            "roots drawn from a checked graph"
        );
        Graph {
            nodes: self.nodes,
            root,
        }
    }
}

impl Nodes {
    pub(crate) fn vals(&self) -> &[Node<ValShape>] {
        &self.vals
    }

    pub(crate) fn comps(&self) -> &[Node<CompShape>] {
        &self.comps
    }

    /// Every node, in [`Self::dense`] order.
    pub(crate) fn nodes(&self) -> impl Iterator<Item = Ix> {
        (0..self.vals.len())
            .map(|i| Ix::Val(ValIx(i)))
            .chain((0..self.comps.len()).map(|i| Ix::Comp(CompIx(i))))
    }

    /// How many nodes there are, of both sorts.
    pub(crate) fn size(&self) -> usize {
        self.vals.len() + self.comps.len()
    }

    /// `ix`'s position among all nodes, for walkers' seen sets.
    pub(crate) fn dense(&self, ix: Ix) -> usize {
        match ix {
            Ix::Val(v) => v.0,
            Ix::Comp(c) => self.vals.len() + c.0,
        }
    }

    pub(crate) fn children(&self, ix: Ix) -> impl Iterator<Item = Ix> + '_ {
        children(match ix {
            Ix::Val(v) => self[v].shape.edges(),
            Ix::Comp(c) => self[c].shape.edges(),
        })
    }

    /// The variable `ix` itself writes, with whether it is weak.
    pub(crate) fn var(&self, ix: Ix) -> Option<(Var, bool)> {
        match ix {
            Ix::Val(v) => match &self[v].shape {
                ValShape::Free { var, weak, .. } => Some((Var::Ty(TyVar(*var)), *weak)),
                // A grade is always quantified.
                ValShape::Handle(grade, _) => grade.var().map(|var| (var, false)),
                ValShape::Record(fields) | ValShape::Variant(fields) => fields.tail.var(),
                ValShape::Unit
                | ValShape::Bytes
                | ValShape::Bool
                | ValShape::Int
                | ValShape::Float
                | ValShape::String
                | ValShape::List(_)
                | ValShape::Map(_)
                | ValShape::Thunk(_) => None,
            },
            Ix::Comp(c) => match self[c].shape {
                CompShape::Free { var, weak } => Some((Var::Comp(CompTyVar(var)), weak)),
                CompShape::Return(grade, _) => grade.var().map(|var| (var, false)),
                CompShape::Fun(..) => None,
            },
        }
    }

    /// The nodes reachable from `from`, each once.
    pub(crate) fn reach(&self, from: Ix) -> Vec<Ix> {
        let mut seen = vec![false; self.size()];
        let mut pending = vec![from];
        let mut out = Vec::new();
        while let Some(ix) = pending.pop() {
            if std::mem::replace(&mut seen[self.dense(ix)], true) {
                continue;
            }
            out.push(ix);
            pending.extend(self.children(ix));
        }
        out
    }

    /// Coinductive bisimilarity of two nodes, so unrolled prefixes of a cycle
    /// compare equal to the cycle.
    pub(crate) fn bisimilar(&self, a: Ix, b: Ix) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![(a, b)];
        while let Some((a, b)) = pending.pop() {
            if a == b || !seen.insert((a, b)) {
                continue;
            }
            let same_head = match (a, b) {
                (Ix::Val(x), Ix::Val(y)) => match (&self[x].shape, &self[y].shape) {
                    (ValShape::Record(x), ValShape::Record(y))
                    | (ValShape::Variant(x), ValShape::Variant(y)) => {
                        if !align_rows(x, y, &mut pending) {
                            return false;
                        }
                        continue;
                    }
                    (ValShape::Handle(g, _), ValShape::Handle(h, _)) => g == h,
                    (ValShape::List(_), ValShape::List(_))
                    | (ValShape::Map(_), ValShape::Map(_))
                    | (ValShape::Thunk(_), ValShape::Thunk(_)) => true,
                    // Leaves and variables; two different heads differ.
                    (x, y) => x == y,
                },
                (Ix::Comp(x), Ix::Comp(y)) => match (&self[x].shape, &self[y].shape) {
                    (CompShape::Return(g, _), CompShape::Return(h, _)) => g == h,
                    (CompShape::Fun(..), CompShape::Fun(..)) => true,
                    (x, y) => x == y,
                },
                (Ix::Val(_), Ix::Comp(_)) | (Ix::Comp(_), Ix::Val(_)) => false,
            };
            if !same_head {
                return false;
            }
            pending.extend(self.children(a).zip(self.children(b)));
        }
        true
    }

    fn check_vars(&self) -> Result<(), DecodeFailure> {
        let mut described = HashMap::new();
        for ix in self.nodes() {
            let Some((var, weak)) = self.var(ix) else {
                continue;
            };
            let deep = match ix {
                Ix::Val(v) => match &self[v].shape {
                    ValShape::Record(fields) | ValShape::Variant(fields) => {
                        matches!(fields.tail, Tail::Open { deep: true, .. })
                    }
                    _ => false,
                },
                Ix::Comp(_) => false,
            };
            let (sort, id) = match var {
                Var::Ty(v) => (VarSort::Value, v.0),
                Var::Comp(v) => (VarSort::Computation, v.0),
                Var::Row(v) => (VarSort::Row, v.0),
                // A grade's every occurrence says the same: quantified.
                Var::Grade(_) => continue,
            };
            let conflict = match described.entry(var) {
                Entry::Vacant(entry) => {
                    entry.insert((weak, deep));
                    false
                }
                // A value or computation variable is its node.
                Entry::Occupied(_) if matches!(var, Var::Ty(_) | Var::Comp(_)) => true,
                Entry::Occupied(entry) => *entry.get() != (weak, deep),
            };
            if conflict {
                return Err(located(
                    DecodeFailure::new(DecodeCause::VariableConflict(VariableConflict {
                        sort,
                        var: u64::from(id).into(),
                    })),
                    ix,
                ));
            }
        }
        Ok(())
    }

    /// No cycle avoids data: the edges out of non-data nodes form no cycle.
    fn check_guarded(&self) -> Result<(), DecodeFailure> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Mark {
            New,
            Active,
            Done,
        }
        let is_data = |ix: Ix| matches!(ix, Ix::Val(v) if self[v].shape.is_data());
        let mut mark = vec![Mark::New; self.size()];
        for start in self.nodes() {
            if mark[self.dense(start)] != Mark::New || is_data(start) {
                continue;
            }
            mark[self.dense(start)] = Mark::Active;
            let mut stack = vec![(start, self.children(start))];
            while let Some((ix, children)) = stack.last_mut() {
                let ix = *ix;
                let Some(child) = children.next() else {
                    mark[self.dense(ix)] = Mark::Done;
                    stack.pop();
                    continue;
                };
                match mark[self.dense(child)] {
                    Mark::Done => {}
                    Mark::Active => {
                        let (sort, id) = sorted(child);
                        return Err(DecodeFailure::new(DecodeCause::UnguardedCycle(
                            UnguardedCycle {
                                sort,
                                id: id.into(),
                            },
                        )));
                    }
                    Mark::New if is_data(child) => {}
                    Mark::New => {
                        mark[self.dense(child)] = Mark::Active;
                        stack.push((child, self.children(child)));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Pair two rows' fields by label, preserving relative spine order for any
/// duplicated scoped label.
fn align_rows(x: &Fields, y: &Fields, pending: &mut Vec<(Ix, Ix)>) -> bool {
    fn by_label(fields: &Fields) -> Vec<(&str, ValIx)> {
        let mut pairs: Vec<_> = fields
            .labels
            .iter()
            .map(|(label, ix)| (label.as_str(), *ix))
            .collect();
        pairs.sort_by_key(|&(label, _)| label);
        pairs
    }

    if x.tail != y.tail || x.labels.len() != y.labels.len() {
        return false;
    }
    for ((lx, ix), (ly, iy)) in by_label(x).into_iter().zip(by_label(y)) {
        if lx != ly {
            return false;
        }
        pending.push((Ix::Val(ix), Ix::Val(iy)));
    }
    true
}

/// `ix`'s sort and position within its array.
const fn sorted(ix: Ix) -> (NodeSort, usize) {
    match ix {
        Ix::Val(v) => (NodeSort::Value, v.0),
        Ix::Comp(c) => (NodeSort::Computation, c.0),
    }
}

/// `failure` at node `ix`'s shape.
fn located(failure: DecodeFailure, ix: Ix) -> DecodeFailure {
    let (sort, index) = sorted(ix);
    failure
        .field("shape")
        .index(index.into())
        .field(match sort {
            NodeSort::Value => "vals",
            NodeSort::Computation => "comps",
        })
}

fn check_bounds<R: Roots>(raw: &RawGraph<R>) -> Result<(), DecodeFailure> {
    let dangling = |ix: Ix| {
        let (sort, id) = sorted(ix);
        let nodes = match sort {
            NodeSort::Value => raw.vals.len(),
            NodeSort::Computation => raw.comps.len(),
        };
        (id >= nodes).then(|| {
            DecodeFailure::new(DecodeCause::DanglingNode(DanglingNode {
                sort,
                id: id.into(),
                nodes: nodes.into(),
            }))
        })
    };
    if let Some(failure) = raw.root.each().find_map(dangling) {
        return Err(failure.field("root"));
    }
    let vals = raw
        .vals
        .iter()
        .enumerate()
        .map(|(i, node)| (Ix::Val(ValIx(i)), node.shape.edges()));
    let comps =
        (raw.comps.iter().enumerate()).map(|(i, node)| (Ix::Comp(CompIx(i)), node.shape.edges()));
    for (ix, edges) in vals.chain(comps) {
        if let Some(failure) = children(edges).find_map(dangling) {
            return Err(located(failure, ix));
        }
    }
    Ok(())
}

impl Serialize for Graph {
    /// As the [`RawGraph`] it was checked from.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let mut raw = serializer.serialize_struct("RawGraph", 3)?;
        raw.serialize_field("vals", &self.nodes.vals)?;
        raw.serialize_field("comps", &self.nodes.comps)?;
        raw.serialize_field("root", &self.root)?;
        raw.end()
    }
}

impl<'de> Deserialize<'de> for Graph {
    /// For formats that carry a message; the marshalled image decodes a
    /// [`RawGraph`] and refuses it through [`Graph::new`] instead.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(RawGraph::deserialize(deserializer)?)
            .map_err(|failure| serde::de::Error::custom(failure.describe()))
    }
}

/// What a `comparable` variable was fixed to: the one run-time operation that
/// fails on two admissible values of different types is ordering a number
/// against text, so that is the one distinction admission must keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Side {
    Number,
    Text,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Number => "a number",
            Self::Text => "text",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Fixed {
    pub(crate) side: Side,
    pub(crate) pointer: String,
}

/// A compiled unit's name: unique in every process that meets it.  A baked
/// unit's id is minted in the build script and travels with its IR; a
/// marshalled parent's travels with its closures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct UnitId {
    process: u64,
    seq: u64,
}

impl UnitId {
    pub(crate) fn fresh() -> Self {
        static PROCESS: OnceLock<u64> = OnceLock::new();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let process = *PROCESS.get_or_init(|| {
            let mut nonce = [0; 8];
            getrandom::fill(&mut nonce).expect("OS randomness");
            u64::from_le_bytes(nonce)
        });
        Self {
            process,
            seq: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// What a session's `comparable` variables were fixed to, per unit: shared
/// by the session's threads, snapshotted into a new session.
#[derive(Debug, Default)]
pub struct Fixings(pub(crate) Mutex<HashMap<(UnitId, u32), Fixed>>);

impl Fixings {
    pub(crate) fn snapshot(&self) -> Self {
        Self(Mutex::new(self.0.lock_ignore_poison().clone()))
    }
}

impl Serialize for Fixings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let table = self.0.lock_ignore_poison();
        serializer.collect_seq(table.iter().map(|(&(unit, var), fixed)| (unit, var, fixed)))
    }
}

impl<'de> Deserialize<'de> for Fixings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let triples = Vec::<(UnitId, u32, Fixed)>::deserialize(deserializer)?;
        Ok(Self(Mutex::new(
            triples
                .into_iter()
                .map(|(unit, var, fixed)| ((unit, var), fixed))
                .collect(),
        )))
    }
}

/// The type a boundary's result was solved at, and the unit whose fixings
/// admission against it shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub(crate) graph: Graph,
    pub(crate) unit: UnitId,
}

/// A site as the wire carries it, before [`Site::new`] checks its graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawSite {
    pub(crate) graph: RawGraph,
    pub(crate) unit: UnitId,
}

impl Deref for Site {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        &self.graph
    }
}

impl Site {
    /// # Errors
    /// As [`Graph::new`], beneath `graph`.
    pub(crate) fn new(raw: RawSite) -> Result<Self, DecodeFailure> {
        Ok(Self {
            graph: Graph::new(raw.graph).map_err(|failure| failure.field("graph"))?,
            unit: raw.unit,
        })
    }

    /// A boundary `Exec`'s site until `typecheck` seals its unit.  Sealing
    /// replaces every pending site (`ir::SiteMap` expects each), so none
    /// reaches admission; should one, its type, the empty variant, admits nothing.
    pub(crate) fn placeholder() -> Arc<Self> {
        static EMPTY: LazyLock<Graph> = LazyLock::new(|| {
            Graph::new(RawGraph {
                vals: vec![Node {
                    shape: ValShape::Variant(Fields {
                        labels: Vec::new(),
                        tail: Tail::Closed,
                    }),
                    witness: None,
                }],
                comps: Vec::new(),
                root: ValIx(0),
            })
            .expect("the empty variant is a graph")
        });
        Arc::new(Self {
            graph: EMPTY.clone(),
            unit: UnitId::fresh(),
        })
    }

    /// Whether both sites belong to one unit.
    #[cfg(test)]
    pub(crate) fn same_unit(&self, other: &Self) -> bool {
        self.unit == other.unit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::DataStep;

    fn node<S>(shape: S) -> Node<S> {
        Node {
            shape,
            witness: None,
        }
    }

    fn raw(vals: Vec<ValShape>, comps: Vec<CompShape>) -> RawGraph {
        RawGraph {
            vals: vals.into_iter().map(node).collect(),
            comps: comps.into_iter().map(node).collect(),
            root: ValIx(0),
        }
    }

    fn refusal(raw: RawGraph) -> DecodeFailure {
        Graph::new(raw).expect_err("an ill-formed graph")
    }

    fn free(var: u32) -> ValShape {
        ValShape::Free {
            var,
            kind: Kind::Any,
            weak: false,
        }
    }

    /// `n` nested lists around an integer, the outermost at index 0.
    fn lists(n: usize) -> RawGraph {
        let mut vals: Vec<_> = (1..=n).map(|i| ValShape::List(ValIx(i))).collect();
        vals.push(ValShape::Int);
        raw(vals, Vec::new())
    }

    #[test]
    fn a_dangling_index_of_either_sort_is_refused_where_it_is_written() {
        let failure = refusal(raw(
            vec![ValShape::Thunk(CompIx(1))],
            vec![CompShape::Free {
                var: 0,
                weak: false,
            }],
        ));
        assert_eq!(
            *failure.cause,
            DecodeCause::DanglingNode(DanglingNode {
                sort: NodeSort::Computation,
                id: 1usize.into(),
                nodes: 1usize.into(),
            })
        );
        assert_eq!(
            failure.path,
            [
                DataStep::Field("vals".into()),
                DataStep::Index(0usize.into()),
                DataStep::Field("shape".into()),
            ]
        );

        let mut root = raw(vec![ValShape::Int], Vec::new());
        root.root = ValIx(1);
        assert!(matches!(
            *refusal(root).cause,
            DecodeCause::DanglingNode(DanglingNode {
                sort: NodeSort::Value,
                ..
            })
        ));
    }

    #[test]
    fn a_cycle_is_refused_unless_it_passes_through_data() {
        let returns = raw(
            vec![ValShape::Thunk(CompIx(0))],
            vec![CompShape::Return(GradeShape::Value, ValIx(0))],
        );
        assert!(matches!(
            *refusal(returns).cause,
            DecodeCause::UnguardedCycle(_)
        ));
        let arrows = raw(
            vec![ValShape::Thunk(CompIx(0)), ValShape::Int],
            vec![CompShape::Fun(ValIx(1), CompIx(0))],
        );
        assert!(matches!(
            *refusal(arrows).cause,
            DecodeCause::UnguardedCycle(UnguardedCycle {
                sort: NodeSort::Computation,
                ..
            })
        ));
        let handle = raw(
            vec![ValShape::Handle(GradeShape::Value, ValIx(0))],
            Vec::new(),
        );
        assert!(matches!(
            *refusal(handle).cause,
            DecodeCause::UnguardedCycle(_)
        ));

        let guarded = raw(
            vec![ValShape::Thunk(CompIx(0)), ValShape::List(ValIx(0))],
            vec![CompShape::Return(GradeShape::Value, ValIx(1))],
        );
        assert!(Graph::new(guarded).is_ok());
    }

    #[test]
    fn a_variable_is_described_once() {
        let conflict = |raw| match *refusal(raw).cause {
            DecodeCause::VariableConflict(conflict) => conflict.sort,
            other => panic!("expected a variable conflict, got {other:?}"),
        };
        let pair = |a, b| {
            let record = ValShape::Record(Fields {
                labels: vec![("a".into(), ValIx(1)), ("b".into(), ValIx(2))],
                tail: Tail::Closed,
            });
            raw(vec![record, a, b], Vec::new())
        };
        assert_eq!(conflict(pair(free(3), free(3))), VarSort::Value);

        let open = |deep, weak| {
            ValShape::Record(Fields {
                labels: Vec::new(),
                tail: Tail::Open { var: 0, deep, weak },
            })
        };
        assert_eq!(
            conflict(pair(open(true, false), open(false, false))),
            VarSort::Row
        );
        assert!(Graph::new(pair(open(true, true), open(true, true))).is_ok());
    }

    #[test]
    fn a_graph_of_any_height_is_checked_without_recursion() {
        assert!(Graph::new(lists(1_000_000)).is_ok());
    }

    #[test]
    fn bisimilar_nodes_unroll_one_cycle() {
        let graph = Graph::new(raw(
            vec![
                ValShape::List(ValIx(1)),
                ValShape::List(ValIx(1)),
                ValShape::Map(ValIx(2)),
            ],
            Vec::new(),
        ))
        .expect("a guarded cycle");
        assert!(graph.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(1))));
        assert!(!graph.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(2))));
    }

    #[test]
    fn bisimilar_rows_ignore_distinct_label_order() {
        let fields = |labels: &[(&str, usize)], tail| Fields {
            labels: labels
                .iter()
                .map(|(l, ix)| ((*l).to_owned(), ValIx(*ix)))
                .collect(),
            tail,
        };
        let rec = |labels, tail| ValShape::Record(fields(labels, tail));
        let var = |labels, tail| ValShape::Variant(fields(labels, tail));

        let records = Graph::new(raw(
            vec![
                rec(&[("a", 2), ("b", 0)], Tail::Closed),
                rec(&[("b", 1), ("a", 2)], Tail::Closed),
                ValShape::Int,
                rec(&[("a", 4), ("b", 3)], Tail::Closed),
                ValShape::Bool,
                rec(
                    &[("a", 2), ("b", 5)],
                    Tail::Open {
                        var: 0,
                        deep: false,
                        weak: false,
                    },
                ),
                rec(
                    &[("b", 6), ("a", 2)],
                    Tail::Open {
                        var: 0,
                        deep: false,
                        weak: false,
                    },
                ),
            ],
            Vec::new(),
        ))
        .expect("guarded cyclic records");
        assert!(records.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(1))));
        assert!(!records.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(3))));
        assert!(records.bisimilar(Ix::Val(ValIx(5)), Ix::Val(ValIx(6))));
        assert!(!records.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(5))));

        let variants = Graph::new(raw(
            vec![
                var(&[("none", 2), ("cons", 0)], Tail::Closed),
                var(&[("cons", 1), ("none", 2)], Tail::Closed),
                ValShape::Unit,
                var(&[("cons", 2), ("none", 3)], Tail::Closed),
            ],
            Vec::new(),
        ))
        .expect("guarded cyclic variants");
        assert!(variants.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(1))));
        assert!(!variants.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(3))));

        // Duplicate scoped labels keep their relative spine order.
        let scoped = Graph::new(raw(
            vec![
                rec(&[("a", 3), ("b", 4), ("a", 4)], Tail::Closed),
                rec(&[("b", 4), ("a", 3), ("a", 4)], Tail::Closed),
                rec(&[("a", 4), ("a", 3), ("b", 4)], Tail::Closed),
                ValShape::Int,
                ValShape::Bool,
            ],
            Vec::new(),
        ))
        .expect("scoped records");
        assert!(scoped.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(1))));
        assert!(!scoped.bisimilar(Ix::Val(ValIx(0)), Ix::Val(ValIx(2))));
    }
}
