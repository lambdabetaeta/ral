//! The names of the exarchate's agents: one name, one agent, for the life of the session.

use super::{Exarchate, Guard};
use crate::failure::{AgentFailure, check_name};
use crate::record::{AgentId, Unavailable};
use std::sync::Arc;

/// A name held while a birth is prepared; from the birth on, the log has it.
#[must_use = "a name is held only until it is dropped"]
pub(crate) struct NameReservation {
    exarchate: Arc<Exarchate>,
    held: Arc<str>,
    id: AgentId,
}

impl NameReservation {
    pub(crate) fn id(&self) -> AgentId {
        self.id
    }

    pub(crate) fn as_arc(&self) -> &Arc<str> {
        &self.held
    }

    #[cfg(test)]
    pub(crate) fn name(&self) -> &str {
        &self.held
    }
}

impl Drop for NameReservation {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.exarchate.lock() {
            let _ = guard.preparing.remove(&self.held);
        }
    }
}

impl Guard<'_> {
    /// Whether no agent was born with `name`, and no birth that is being prepared holds it.
    fn free(&self, name: &str) -> bool {
        !self.preparing.contains(name) && self.log.bearer(name).is_none()
    }

    /// Why no new agent can have `name`, if none can; `asker`, or else the person, wants it.
    fn allows(&self, name: &str, asker: Option<AgentId>) -> Result<(), AgentFailure> {
        check_name(name).map_err(AgentFailure::NameMalformed)?;
        (self.free(name).then_some(()))
            .ok_or_else(|| AgentFailure::NameTaken(self.refusal(name, asker)))
    }

    fn refusal(&self, name: &str, asker: Option<AgentId>) -> String {
        let bearer = self.log.bearer(name);
        let living = bearer.and_then(|id| self.living(id).ok().flatten());
        let view = living.and_then(|live| self.view(&live.who).ok());
        let standing = match &view {
            // A name that no agent in the log bears is held by a birth.
            None if bearer.is_none() => "is at work",
            None => "has ended",
            Some(view) if view.mail().is_dismissed() => "was dismissed",
            Some(view) if view.working() => "is at work",
            Some(_) => "has quiesced",
        };
        let rename = "choose another name";
        let way = match (view.map(|view| view.who().id), asker) {
            (Some(_), None) => format!("`/focus {name}` shows it, or {rename}"),
            (Some(id), Some(asker)) if asker != id && self.may_tag(asker, id) => {
                format!("post to it to go on with it, or {rename}")
            }
            _ => rename.into(),
        };
        format!("`{name}` is taken, by an agent that {standing}; {way}")
    }
}

impl Exarchate {
    /// A new agent's ID and name: `wanted`, which `asker` or else the person asks for, or else
    /// the first free `agent-N`. A refused name spends no ID.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        wanted: Option<&str>,
        asker: Option<AgentId>,
    ) -> Result<Result<NameReservation, AgentFailure>, Unavailable> {
        let mut guard = self.lock()?;
        guard.check_running()?;
        let name: Arc<str> = match wanted {
            Some(wanted) => {
                if let Err(why) = guard.allows(wanted, asker) {
                    return Ok(Err(why));
                }
                wanted.into()
            }
            None => (1..=u64::MAX)
                .map(|n| format!("agent-{n}"))
                .find(|name| guard.free(name))
                .expect("finitely many names are taken")
                .into(),
        };
        let id = guard.allocate()?;
        let _ = guard.preparing.insert(Arc::clone(&name));
        drop(guard);
        Ok(Ok(NameReservation {
            exarchate: Arc::clone(self),
            held: name,
            id,
        }))
    }
}

#[cfg(test)]
impl Exarchate {
    /// `wanted`, as the person asks for it.
    pub(crate) fn name(self: &Arc<Self>, wanted: &str) -> Result<NameReservation, AgentFailure> {
        self.reserve(Some(wanted), None)
            .expect("the exarchate goes on")
    }

    pub(crate) fn unnamed(self: &Arc<Self>) -> NameReservation {
        let reserved = self.reserve(None, None).expect("the exarchate goes on");
        reserved.expect("a free name is never refused")
    }

    pub(crate) fn nothing_reserved(&self) -> bool {
        (self.lock().expect("exarchate lock intact"))
            .preparing
            .is_empty()
    }
}
