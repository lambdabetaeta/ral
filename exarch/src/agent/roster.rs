//! Fresh projections of fleet identity and mailbox status.

use crate::agent::fleet::Fleet;
use crate::bus::AgentAddress;
use crate::enquiry::{AgentInfo, RosterState, Spawner, Summary};
use crate::record::ChildStatus;
use std::time::Duration;

impl AgentInfo {
    fn of(agent: &AgentAddress) -> Option<Self> {
        let (state, idle) = agent
            .inspect(|view| {
                if !view.is_live() {
                    return None;
                }
                let state = if view.working() {
                    if view.busy() {
                        RosterState::WaitingOnAgents
                    } else {
                        RosterState::Busy
                    }
                } else if matches!(view.report(), Some(ChildStatus::Replied(_))) {
                    RosterState::Replied
                } else {
                    RosterState::Waiting
                };
                Some((
                    state,
                    view.rest_since().map_or(Duration::ZERO, |at| at.elapsed()),
                ))
            })
            .ok()
            .flatten()?;
        Some(Self {
            name: agent.name().to_owned(),
            spawner: agent
                .parent()
                .map_or(Spawner::Human, |up| Spawner::Agent(up.name().to_owned())),
            log_dir: agent.log_dir().path().to_path_buf(),
            elapsed: agent.elapsed(),
            state,
            idle,
        })
    }
}
pub(crate) fn listing(reader: &AgentAddress, fleet: &Fleet) -> Vec<AgentInfo> {
    let root = reader.root().id();
    fleet
        .registry
        .addresses()
        .iter()
        .filter(|node| node.root().id() == root)
        .filter_map(AgentInfo::of)
        .collect()
}
pub(crate) fn summary(reader: &AgentAddress, fleet: &Fleet) -> Summary {
    let root = reader.root().id();
    let reader = reader.id();
    fleet
        .registry
        .addresses()
        .into_iter()
        .filter(|node| node.id() != reader && node.root().id() == root)
        .filter_map(|node| {
            node.inspect(|view| {
                view.is_live().then(|| {
                    node.parent().is_some_and(|parent| parent.id() == reader)
                        && !view.working()
                        && matches!(view.report(), Some(ChildStatus::Replied(_)))
                })
            })
            .ok()
            .flatten()
        })
        .fold(
            Summary {
                live: 0,
                replied: 0,
            },
            |sum, replied| Summary {
                live: sum.live + 1,
                replied: sum.replied + usize::from(replied),
            },
        )
}
