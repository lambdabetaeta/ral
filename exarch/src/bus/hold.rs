//! A hold on the whole run: while one lives, no agent takes up an item.

use super::mailbox::{Ended, RebindMode, RebindOutcome, RebindRequest};
use super::run::Run;
use crate::record::AgentId;
use ral_core::authority::policy::GrantStack;
use ral_core::path::CwdPath;
use std::sync::Arc;

/// While it lives, no agent takes up an item: no exchange or command runs and no
/// engine is dialled. An open job stays open and may settle.
#[derive(Debug)]
#[must_use = "the hold ends when it is dropped"]
pub struct Hold(Arc<Run>);

impl Run {
    /// `None` while any agent has an item in hand, or another hold lives.
    pub(crate) fn try_hold(self: &Arc<Self>) -> Option<Hold> {
        let mut guard = self.lock().ok()?;
        if guard.held || guard.desks.values().any(|desk| desk.active) {
            return None;
        }
        guard.held = true;
        drop(guard);
        Some(Hold(Arc::clone(self)))
    }
}

impl Hold {
    /// Reboot a root's engine, on this machine, under `grants`, at `cwd` if given, its
    /// prompt rendered from the `system` template if given. A helper or a
    /// multi-root fleet is refused.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn rebind(
        &mut self,
        root: AgentId,
        grants: GrantStack,
        cwd: Option<CwdPath>,
        system: Option<String>,
        mode: RebindMode,
    ) -> Result<RebindOutcome, Ended> {
        let (reply, outcome) = std::sync::mpsc::sync_channel(1);
        let ended = |_| Ended(root);
        let mut guard = self.0.lock().map_err(ended)?;
        let who = &guard.desk(root).map_err(ended)?.who;
        if who.parent().is_some() {
            return Ok(RebindOutcome::Failed(format!(
                "agent '{}' is a helper, not a root: only a root's engine can be rebound",
                who.name
            )));
        }
        let roots = guard
            .desks
            .values()
            .filter(|desk| desk.who.parent().is_none() && guard.desk(desk.who.id).is_ok())
            .count();
        if roots > 1 {
            return Ok(RebindOutcome::Failed(format!(
                "cannot rebind agent '{}': {roots} roots share this fleet, and launch grants belong to the whole fleet",
                who.name
            )));
        }
        guard.desk_mut(root).map_err(ended)?.rebind = Some(RebindRequest {
            grants,
            cwd,
            system,
            mode,
            reply,
        });
        drop(guard);
        outcome.recv().map_err(|_| Ended(root))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.held = false;
        }
    }
}
