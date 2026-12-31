//! The names of the exarchate's agents: each held by one, and free once it is gone for good.

use super::mailbox::Actor;
use super::{Exarchate, Guard};
use crate::failure::{AgentFailure, check_name};
use crate::record::{AgentId, End, Unavailable};
use ral_core::process::Scope;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct NameEntry {
    id: AgentId,
    gone: bool,
}

/// An agent's hold on its name. Dropping it takes the exarchate's lock.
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
            guard.names.get_mut(&self.held).expect("a held name").gone = true;
        }
    }
}

impl Guard<'_> {
    pub(super) fn holder(&self, name: &str) -> Option<AgentId> {
        self.names.get(name).map(|holder| holder.id)
    }

    /// Whether nothing bars another agent from `name`.
    fn free(&self, name: &str) -> bool {
        self.names
            .get(name)
            .is_none_or(|holder| holder.gone && self.releasable(holder.id))
    }

    /// Why no new agent can have `name` now, if none can.
    fn allows(&self, name: &str) -> Result<(), AgentFailure> {
        check_name(name).map_err(AgentFailure::NameMalformed)?;
        (self.free(name).then_some(())).ok_or_else(|| AgentFailure::NameTaken(name.to_owned()))
    }

    /// Whether `id` was never born, or its close is certified, in a healthy exarchate.
    fn releasable(&self, id: AgentId) -> bool {
        self.health().is_ok()
            && self.log.node(id).is_none_or(
                |node| matches!(node.end, End::Closed(line) if line <= self.certified.commit),
            )
    }
}

impl Actor {
    /// Wait until `helper`, dismissed, has let go of its name, or `within` is over.
    pub(crate) fn await_release(&self, helper: AgentId, within: &Scope) {
        let Ok(mut guard) = self.exarchate().lock() else {
            return;
        };
        let bears = |entry: &NameEntry| entry.id == helper && !entry.gone;
        while within.poll().is_ok() && guard.names.values().any(bears) {
            let Ok(woken) = guard.wait(Some(Duration::from_millis(100))) else {
                return;
            };
            guard = woken;
        }
    }
}

impl Exarchate {
    /// A new agent's ID and name, `wanted` or else the first free `agent-N`.
    /// A refused name spends no ID.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        wanted: Option<&str>,
    ) -> Result<Result<NameReservation, AgentFailure>, Unavailable> {
        let mut guard = self.lock()?;
        guard.check_running()?;
        let name: Arc<str> = match wanted {
            Some(wanted) => {
                if let Err(why) = guard.allows(wanted) {
                    return Ok(Err(why));
                }
                wanted.into()
            }
            None => (1..=guard.names.len() + 1)
                .map(|n| format!("agent-{n}"))
                .find(|name| guard.free(name))
                .expect("a finite table leaves an unused name")
                .into(),
        };
        let id = guard.allocate()?;
        let holder = NameEntry { id, gone: false };
        let _ = guard.names.insert(Arc::clone(&name), holder);
        drop(guard);
        Ok(Ok(NameReservation {
            exarchate: Arc::clone(self),
            held: name,
            id,
        }))
    }

    /// The hold of a started or resumed agent on its recorded name, which no
    /// other open agent bears.
    pub(super) fn hold_name(self: &Arc<Self>, id: AgentId, name: &Arc<str>) -> NameReservation {
        if let Ok(mut guard) = self.lock() {
            let holder = NameEntry { id, gone: false };
            let _ = guard.names.insert(Arc::clone(name), holder);
        }
        NameReservation {
            exarchate: Arc::clone(self),
            held: Arc::clone(name),
            id,
        }
    }
}

#[cfg(test)]
impl NameReservation {
    /// Registered nowhere, for an owner's end that is never dropped.
    pub(super) fn unregistered(exarchate: Arc<Exarchate>, id: AgentId, held: Arc<str>) -> Self {
        Self {
            exarchate,
            held,
            id,
        }
    }
}

#[cfg(test)]
impl Exarchate {
    pub(crate) fn name(self: &Arc<Self>, wanted: &str) -> Result<NameReservation, AgentFailure> {
        self.reserve(Some(wanted)).expect("the exarchate goes on")
    }

    pub(crate) fn unnamed(self: &Arc<Self>) -> NameReservation {
        let reserved = self.reserve(None).expect("the exarchate goes on");
        reserved.expect("a free name is never refused")
    }

    pub(crate) fn all_names_free(&self) -> bool {
        let guard = self.lock().expect("exarchate lock intact");
        // A test fleet's root holds its name for the fleet's life.
        guard
            .names
            .keys()
            .all(|name| &**name == "fixture" || guard.free(name))
    }

    pub(super) fn releasable(&self, id: AgentId) -> bool {
        self.lock().is_ok_and(|guard| guard.releasable(id))
    }
}
