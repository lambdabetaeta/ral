//! Fresh projections of fleet identity and mailbox status.

use crate::agent::fleet::Fleet;
use crate::enquiry::{AgentInfo, RosterState, Spawner, Summary};
use crate::exarchate::{AgentAddress, View};
use crate::record::Status;
use ral_core::data::datum::UnsignedInt;
use std::time::Duration;

impl RosterState {
    fn of(view: &View<'_>) -> Self {
        if view.mail().is_dismissed() {
            Self::Dismissed
        } else if view.working() {
            if view.waits() && !view.active() {
                Self::WaitingOnAgents
            } else {
                Self::Busy
            }
        } else if matches!(view.report(), Some(Status::Replied(_))) {
            Self::Replied
        } else {
            Self::Waiting
        }
    }
}

impl AgentInfo {
    fn of(view: &View<'_>) -> Self {
        let idle = view
            .quiesced_since()
            .map_or(Duration::ZERO, |at| at.elapsed());
        Self {
            name: view.who().name.to_string(),
            spawner: view
                .who()
                .parent()
                .map_or(Spawner::Human, |up| Spawner::Agent(up.name.to_string())),
            elapsed_s: UnsignedInt(view.elapsed().as_secs()),
            state: RosterState::of(view),
            idle_s: UnsignedInt(idle.as_secs()),
            background: view.background(),
        }
    }
}
/// Every living agent of the exarchate, so that one finds whom to tag.
pub(crate) fn listing(fleet: &Fleet) -> Vec<AgentInfo> {
    fleet.exarchate.survey(|view| Some(AgentInfo::of(view)))
}
pub(crate) fn summary(reader: &AgentAddress, fleet: &Fleet) -> Summary {
    let root = reader.who().root().id;
    let reader = reader.id();
    let replied = fleet.exarchate.survey(|view| {
        let (who, state) = (view.who(), RosterState::of(view));
        (who.id != reader && who.root().id == root && state != RosterState::Dismissed)
            .then(|| who.parent_id() == Some(reader) && state == RosterState::Replied)
    });
    Summary {
        live: UnsignedInt(replied.len()),
        replied: UnsignedInt(replied.into_iter().filter(|&replied| replied).count()),
    }
}
