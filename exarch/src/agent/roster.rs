//! Fresh projections of fleet identity and mailbox status.

use crate::agent::fleet::Fleet;
use crate::bus::{AgentAddress, View};
use crate::enquiry::{AgentInfo, RosterState, Spawner, Summary};
use crate::record::Status;
use ral_core::data::datum::UnsignedInt;
use std::time::Duration;

impl AgentInfo {
    fn of(view: &View<'_>) -> Self {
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
        let idle = view.rest_since().map_or(Duration::ZERO, |at| at.elapsed());
        Self {
            name: view.who().name.to_string(),
            spawner: view
                .who()
                .parent()
                .map_or(Spawner::Human, |up| Spawner::Agent(up.name.to_string())),
            elapsed_s: UnsignedInt(view.elapsed().as_secs()),
            state,
            idle_s: UnsignedInt(idle.as_secs()),
        }
    }
}
pub(crate) fn listing(reader: &AgentAddress, fleet: &Fleet) -> Vec<AgentInfo> {
    let root = reader.who().root().id;
    fleet
        .log
        .survey(|view| (view.who().root().id == root).then(|| AgentInfo::of(view)))
}
pub(crate) fn summary(reader: &AgentAddress, fleet: &Fleet) -> Summary {
    let root = reader.who().root().id;
    let reader = reader.id();
    fleet
        .log
        .survey(|view| {
            let who = view.who();
            (who.id != reader && who.root().id == root).then(|| {
                who.parent_id() == Some(reader)
                    && !view.working()
                    && matches!(view.report(), Some(Status::Replied(_)))
            })
        })
        .into_iter()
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
