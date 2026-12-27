//! One agent's folds, stepped on copies when a line is applied.

use super::{
    AgentId, FolderChange, FolderOutcome, LocalControl, LocalPost, LocalSender, Mail, Model,
    PostId, ScheduleOrigin, Schedules, Selected, SharedFolder, Verb,
};
use crate::card::Card;
use crate::policy::Profile;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The cards an agent has pinned, by slot, shared so that a step copies none.
pub(crate) type Pins = BTreeMap<String, Arc<Card>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlState {
    pub(super) mail: Mail,
    pub(super) schedules: Schedules,
    pub(super) pins: Pins,
    brief: Option<Arc<str>>,
    folders: Vec<SharedFolder>,
    profile: Option<Profile>,
    /// The places there of folders asked back, by the asking.
    asked_back: BTreeMap<PostId, usize>,
    model: Model,
}

impl ControlState {
    pub(super) fn open(selected: Selected) -> Self {
        Self {
            mail: Mail::new(),
            schedules: Schedules::new(),
            pins: Pins::new(),
            brief: None,
            folders: Vec::new(),
            profile: None,
            asked_back: BTreeMap::new(),
            model: Model::new(selected),
        }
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
        self.mail.step_local(line, parent, control)?;
        if let LocalControl::Briefed(told) = control {
            self.brief = Some(told.brief.as_str().into());
            self.folders.clone_from(&told.folders);
            self.profile = told.profile;
            // An end answers nothing.
            if !matches!(told.outcome, Some(FolderOutcome::Ended { .. })) {
                let mail = &self.mail;
                self.asked_back.retain(|&post, _| mail.post(post).is_some());
            }
        }
        if let LocalControl::Posted(LocalPost {
            sender: LocalSender::Command(Verb::Folder(FolderChange::Withdraw { folder, .. })),
            ..
        }) = control
        {
            let _ = self.asked_back.insert(PostId(line), *folder);
        }
        self.schedules.step_local(line, control)?;
        self.model.step_local(control)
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

    pub(crate) fn brief(&self) -> Option<&Arc<str>> {
        self.brief.as_ref()
    }

    /// What a restoring may share: nothing asked back, unless the answer was that nothing changed.
    pub(crate) fn shared(&self) -> impl Iterator<Item = &SharedFolder> {
        (self.folders.iter().enumerate())
            .filter(|(at, folder)| {
                folder.withdrawn.is_none() && !self.asked_back.values().any(|back| back == at)
            })
            .map(|(_, folder)| folder)
    }

    pub(crate) fn profile(&self) -> Option<Profile> {
        self.profile
    }

    pub(crate) fn model(&self) -> &Model {
        &self.model
    }
}
