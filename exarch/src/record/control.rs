//! One agent's folds, stepped on copies when a line is applied.

use super::{
    AgentCommand, AgentId, Brief, FolderChange, FolderOutcome, Listening, LocalControl, LocalPost,
    LocalSender, Mail, Model, ModelSelection, NonEmpty, PostId, Proposal, RecordedFolder,
    ScheduleOrigin, Schedules, Sender,
};
use crate::card::Card;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The cards an agent has pinned, by slot, shared so that a step copies none.
pub(crate) type Pins = BTreeMap<String, Arc<Card>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlState {
    pub(super) mail: Mail,
    pub(super) schedules: Schedules,
    pub(super) pins: Pins,
    /// By the line that made it.
    pub(super) proposal: Option<(u64, Arc<Proposal>)>,
    pub(super) listening: Option<Listening>,
    brief: Option<Arc<Brief>>,
    /// The places in it of folders asked back, by the asking.
    asked_back: BTreeMap<PostId, usize>,
    model: Model,
    /// The one it was born with.
    pub(super) name: Arc<str>,
}

impl ControlState {
    pub(super) fn open(selected: ModelSelection, name: &str) -> Self {
        Self {
            mail: Mail::new(),
            schedules: Schedules::new(),
            pins: Pins::new(),
            proposal: None,
            listening: None,
            brief: None,
            asked_back: BTreeMap::new(),
            model: Model::new(selected),
            name: name.into(),
        }
    }

    /// What retires a provider reset: its bookings, and the wakeups of it still pending.
    pub(crate) fn reset_retirement(&self) -> Option<NonEmpty<LocalControl>> {
        let reset = |origin| origin == ScheduleOrigin::ProviderReset;
        let unschedule = (self.schedules.iter())
            .filter(|(_, schedule)| reset(schedule.origin))
            .map(|(label, _)| LocalControl::Unscheduled {
                label: label.into(),
            });
        let pending = self.mail.pending().filter_map(|(id, post)| {
            matches!(post.sender, Sender::Wakeup { origin, .. } if reset(origin)).then_some(id)
        });
        let withdraw = NonEmpty::collect(pending).map(|posts| LocalControl::Withdrawn { posts });
        NonEmpty::collect(unschedule.chain(withdraw))
    }

    pub(super) fn step_local(
        &mut self,
        line: u64,
        parent: Option<AgentId>,
        control: &LocalControl,
    ) -> Result<(), String> {
        if matches!(control, LocalControl::Scheduled { schedule, .. }
            if schedule.origin == ScheduleOrigin::ProviderReset && parent.is_some())
        {
            return Err("only a human root can book a provider reset".into());
        }
        if let LocalControl::Pinned { key, card } = control {
            match card {
                Some(card) => drop(self.pins.insert(key.clone(), Arc::new(card.clone()))),
                None => drop(self.pins.remove(key)),
            }
        }
        if let LocalControl::Proposed(proposal) = control {
            self.proposal = (proposal.as_deref().cloned()).map(|asked| (line, Arc::new(asked)));
        }
        if let LocalControl::Posted(LocalPost {
            sender: LocalSender::Server { cursor },
            ..
        }) = control
        {
            let heard = self.listening.take().ok_or("the agent does not listen")?;
            self.listening = cursor.clone().map(|cursor| Listening { cursor, ..heard });
        }
        self.mail.step_local(line, parent, control)?;
        if let LocalControl::Briefed(told) = control {
            self.brief = Some(Arc::new(told.clone()));
            // An end answers nothing.
            if !matches!(told.outcome, Some(FolderOutcome::Ended { .. })) {
                let mail = &self.mail;
                self.asked_back.retain(|&post, _| mail.post(post).is_some());
            }
        }
        if let LocalControl::Posted(LocalPost {
            sender:
                LocalSender::Command(AgentCommand::Folder(FolderChange::Withdraw { folder, .. })),
            ..
        }) = control
        {
            let _ = self.asked_back.insert(PostId(line), *folder);
        }
        self.schedules.step_local(line, control)?;
        self.model.step_local(control)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn mail(&self) -> &Mail {
        &self.mail
    }

    pub(crate) fn schedules(&self) -> &Schedules {
        &self.schedules
    }

    pub(crate) fn pins(&self) -> &Pins {
        &self.pins
    }

    /// The change of a config file that waits for the person, and the line that made it.
    pub(crate) fn proposal(&self) -> Option<(u64, &Arc<Proposal>)> {
        (self.proposal.as_ref()).map(|(line, proposal)| (*line, proposal))
    }

    pub(crate) fn listening(&self) -> Option<&Listening> {
        self.listening.as_ref()
    }

    pub(crate) fn brief(&self) -> Option<&Arc<Brief>> {
        self.brief.as_ref()
    }

    /// Folders eligible to share on resume. A withdrawal request excludes its folder unless the outcome confirms no change.
    pub(crate) fn shared(&self) -> impl Iterator<Item = &RecordedFolder> {
        (self.brief.iter())
            .flat_map(|brief| brief.folders.iter().enumerate())
            .filter(|(at, folder)| {
                folder.withdrawn.is_none() && !self.asked_back.values().any(|back| back == at)
            })
            .map(|(_, folder)| folder)
    }

    pub(crate) fn model(&self) -> &Model {
        &self.model
    }
}
