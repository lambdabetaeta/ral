//! Fresh projections of fleet identity and mailbox status.

use crate::agent::fleet::Fleet;
use crate::bus::AgentAddress;
use crate::enquiry::{AgentInfo, RosterState, Spawner, Summary};
use crate::record::Status;
use ral_core::data::datum::UnsignedInt;
use std::time::Duration;

impl AgentInfo {
    fn of(agent: &AgentAddress) -> Option<Self> {
        let (state, elapsed, idle) = agent
            .inspect(|view| {
                if !view.is_live() {
                    return None;
                }
                let state = if view.working() {
                    if view.waits() && !view.active() {
                        RosterState::WaitingOnAgents
                    } else {
                        RosterState::Busy
                    }
                } else if matches!(view.report(), Some(Status::Replied(_))) {
                    RosterState::Replied
                } else {
                    RosterState::Waiting
                };
                Some((
                    state,
                    view.elapsed(),
                    view.rest_since().map_or(Duration::ZERO, |at| at.elapsed()),
                ))
            })
            .ok()
            .flatten()?;
        Some(Self {
            name: agent.name().to_owned(),
            spawner: agent
                .parent()
                .map_or(Spawner::Human, |up| Spawner::Agent(up.name.to_string())),
            elapsed_s: UnsignedInt(elapsed.as_secs()),
            state,
            idle_s: UnsignedInt(idle.as_secs()),
        })
    }
}
pub(crate) fn listing(reader: &AgentAddress, fleet: &Fleet) -> Vec<AgentInfo> {
    let root = reader.who().root().id;
    fleet
        .registry
        .addresses()
        .iter()
        .filter(|node| node.who().root().id == root)
        .filter_map(AgentInfo::of)
        .collect()
}
pub(crate) fn summary(reader: &AgentAddress, fleet: &Fleet) -> Summary {
    let root = reader.who().root().id;
    let reader = reader.id();
    fleet
        .registry
        .addresses()
        .into_iter()
        .filter(|node| node.id() != reader && node.who().root().id == root)
        .filter_map(|node| {
            node.inspect(|view| {
                view.is_live().then(|| {
                    node.parent().is_some_and(|parent| parent.id == reader)
                        && !view.working()
                        && matches!(view.report(), Some(Status::Replied(_)))
                })
            })
            .ok()
            .flatten()
        })
        .fold(
            Summary {
                live: UnsignedInt(0),
                replied: UnsignedInt(0),
            },
            |sum, replied| Summary {
                live: UnsignedInt(sum.live.0 + 1),
                replied: UnsignedInt(sum.replied.0 + usize::from(replied)),
            },
        )
}
