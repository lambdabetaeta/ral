//! The durable topology of a run.

use super::{AgentId, Lineage};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Open,
    Closed(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) lineage: Lineage,
    pub(crate) root: AgentId,
    pub(crate) birth: u64,
    /// The latest line that touched the agent.
    pub(crate) last: u64,
    pub(crate) epoch: u64,
    pub(crate) end: End,
}

impl Node {
    pub(crate) fn is_open(self) -> bool {
        self.end == End::Open
    }
}

pub(super) type ForestDelta = BTreeMap<AgentId, Node>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Forest {
    nodes: BTreeMap<AgentId, Node>,
    next: u64,
}

impl Forest {
    pub(crate) fn get(&self, agent: AgentId) -> Option<&Node> {
        self.nodes.get(&agent)
    }

    /// Whether the exarchate was founded so that it can be resumed.
    pub(crate) fn resumable(&self) -> bool {
        (self.get(AgentId::new(0)))
            .is_some_and(|node| matches!(node.lineage, Lineage::Found { resumable: true }))
    }

    /// Whether an agent of the human's is open.
    pub(crate) fn answers(&self) -> bool {
        (self.iter()).any(|(_, node)| node.is_open() && node.lineage.parent().is_none())
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = (AgentId, &Node)> + Clone {
        self.nodes.iter().map(|(&id, node)| (id, node))
    }

    pub(super) fn allocate(&mut self) -> Option<AgentId> {
        let id = AgentId::new(self.next);
        self.next = self.next.checked_add(1)?;
        Some(id)
    }

    /// Apply only the changes an accepted line returned.
    pub(super) fn install(&mut self, delta: ForestDelta) {
        if let Some((&id, _)) = delta.last_key_value() {
            self.next = self.next.max(id.get().checked_add(1).expect("accepted ID"));
        }
        self.nodes.extend(delta);
    }

    /// Closed helpers of an open parent's current epoch, each with that parent.
    pub(crate) fn retained_helpers(&self) -> impl Iterator<Item = (AgentId, AgentId)> {
        self.iter().filter_map(|(id, node)| {
            let End::Closed(line) = node.end else {
                return None;
            };
            let above = node.lineage.parent()?;
            let parent = self.get(above)?;
            (parent.is_open() && line > parent.epoch).then_some((id, above))
        })
    }

    pub(crate) fn subtree(&self, agent: AgentId) -> Vec<AgentId> {
        let mut ids = BTreeSet::new();
        for (&id, node) in self.nodes.range(agent..) {
            if node.is_open()
                && (id == agent || node.lineage.parent().is_some_and(|p| ids.contains(&p)))
            {
                let _ = ids.insert(id);
            }
        }
        ids.into_iter().collect()
    }
}
