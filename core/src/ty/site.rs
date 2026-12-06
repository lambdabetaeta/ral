//! Frozen type graphs: the shared node language of [`Site`] and
//! [`crate::ty::Scheme`].
//!
//! No `ValClos` or unifier lives here; runtime admission walks [`Site`] in
//! `shell::runtime::admit`.

use crate::fact::{DanglingNode, DecodeCause, DecodeFailure};
use crate::source::Span;
use crate::sync::LockExt as _;
use crate::ty::Kind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) type Id = usize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Node {
    pub(crate) shape: Shape,
    /// The use that imposed this structure, or this kind.
    pub(crate) witness: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Shape {
    Unit,
    Bytes,
    Bool,
    Int,
    Float,
    String,
    List(Id),
    Map(Id),
    Handle(GradeShape, Id),
    Record(Fields),
    Variant(Fields),
    Thunk(Id),
    Free { var: u32, kind: Kind, weak: bool },
    Return(GradeShape, Id),
    Fun(Id, Id),
    FreeComp { var: u32, weak: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GradeShape {
    Value,
    Output,
    Free(u32),
}

/// A row's labels in spine order, and how it ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Fields {
    pub(crate) labels: Vec<(String, Id)>,
    pub(crate) tail: Tail,
}

impl Fields {
    /// Distinct label names in spine order.
    pub(crate) fn unique_names(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::with_capacity(self.labels.len());
        self.labels
            .iter()
            .filter(|(name, _)| seen.insert(name.as_str()))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Tail {
    Closed,
    Open { var: u32, deep: bool, weak: bool },
}

/// Certify that `root` and every child edge in `nodes` name an in-bounds node,
/// so walkers and doors may index `nodes` unchecked.
pub(crate) fn check_graph(nodes: &[Node], root: Id) -> Result<(), DecodeFailure> {
    let dangling = |id: Id| {
        DecodeFailure::new(DecodeCause::DanglingNode(DanglingNode {
            id: id.into(),
            nodes: nodes.len().into(),
        }))
    };
    if root >= nodes.len() {
        return Err(dangling(root).field("root"));
    }
    for (index, node) in nodes.iter().enumerate() {
        if let Some(id) = node.shape.ids().into_iter().find(|&id| id >= nodes.len()) {
            return Err(dangling(id)
                .field("shape")
                .index(index.into())
                .field("nodes"));
        }
    }
    Ok(())
}

/// What a `comparable` variable was fixed to: the one run-time operation that
/// fails on two admissible values of different types is ordering a number
/// against text, so that is the one distinction a door must keep.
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

/// The type a boundary's result was solved at, and what a door needs to admit
/// a value against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub(crate) nodes: Arc<[Node]>,
    pub(crate) root: Id,
    pub(crate) unit: UnitId,
}

impl Shape {
    pub(crate) const fn has_weak_here(&self) -> bool {
        matches!(
            self,
            Self::Free { weak: true, .. }
                | Self::FreeComp { weak: true, .. }
                | Self::Record(Fields {
                    tail: Tail::Open { weak: true, .. },
                    ..
                })
                | Self::Variant(Fields {
                    tail: Tail::Open { weak: true, .. },
                    ..
                })
        )
    }

    /// The nodes this one names.
    fn ids(&self) -> Vec<Id> {
        let labelled = |fields: &Fields| fields.labels.iter().map(|&(_, id)| id).collect();
        match self {
            Self::Unit
            | Self::Bytes
            | Self::Bool
            | Self::Int
            | Self::Float
            | Self::String
            | Self::Free { .. }
            | Self::FreeComp { .. } => Vec::new(),
            Self::List(id)
            | Self::Map(id)
            | Self::Handle(_, id)
            | Self::Thunk(id)
            | Self::Return(_, id) => vec![*id],
            Self::Fun(domain, codomain) => vec![*domain, *codomain],
            Self::Record(fields) | Self::Variant(fields) => labelled(fields),
        }
    }
}

impl Site {
    /// A decoded site names only its own nodes, which a door indexes unchecked.
    ///
    /// # Errors
    /// The first node id, root or within a node, with no node.
    pub(crate) fn check(&self) -> Result<(), DecodeFailure> {
        check_graph(&self.nodes, self.root)
    }

    /// Unsealed placeholder allocated for a boundary `Exec` during generation
    /// and replaced by `SiteSealer` at unit exit; empty `nodes` makes both
    /// `Site::check` (`DanglingNode`) and `Site::admit` reject it.
    pub(crate) fn placeholder() -> Arc<Self> {
        Arc::new(Self {
            nodes: Arc::new([]),
            root: 0,
            unit: UnitId::fresh(),
        })
    }

    /// Whether both sites belong to one unit.
    #[cfg(test)]
    pub(crate) fn same_unit(&self, other: &Self) -> bool {
        self.unit == other.unit
    }
}
