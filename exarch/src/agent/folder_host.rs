//! A change of the folders shared, which the root makes and writes down.

use crate::agent::Agent;
use crate::record::{Brief, FolderChange, FolderOutcome, PostId, Survivors, Unavailable};
use ral_core::authority::policy::GrantStack;
use ral_core::path::CwdPath;
use ral_core::process::Scope;
use ral_core::sync::LockExt;
use std::sync::Arc;

pub type Rebind<'a> = dyn FnMut(GrantStack, CwdPath, String, Survivors) -> RebindOutcome + 'a;

/// The folders that an exarchate's shells have.
pub trait FolderHost: Send {
    fn brief(&self, outcome: Option<FolderOutcome>) -> Brief;

    /// `rebind` is for a shell on this computer.
    fn change(&mut self, change: &FolderChange, rebind: &mut Rebind<'_>) -> FolderOutcome;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebindOutcome {
    /// The new engine is in place, and every prior helper and outgoing engine
    /// retirement was certified.
    Rebound,
    /// Nothing changed: these workers and helpers still run.
    Busy { workers: Vec<String> },
    /// Nothing changed, and the root lives on.
    Failed(String),
    /// The session log refused the new system prompt: nothing was rebound,
    /// and the root ends, as on any log failure.
    LogRefused(String),
    /// Something the root ran could not be certified stopped, so it has
    /// ended unrebound.
    Ended { teardown_failures: Vec<String> },
}

impl Agent {
    /// `false` once the agent is to end.
    pub(super) fn change_folders(
        &mut self,
        post: PostId,
        change: &FolderChange,
        within: &Scope,
    ) -> Result<bool, Unavailable> {
        let fleet = Arc::clone(&self.fleet);
        let folder_host = fleet.launch.policy.folder_host.as_ref();
        let mut folder_host = folder_host
            .expect("taken up where there is a folder host")
            .lock_ignore_poison();
        // Certify the withdrawal request before changing any shares.
        fleet.exarchate.certify(post.get())?;
        crate::crash::hit(crate::crash::Point::FoldersAsked);
        let outcome = folder_host.change(change, &mut |grants, cwd, system, survivors| {
            self.rebind(grants, cwd, system, survivors, within)
        });
        crate::crash::hit(crate::crash::Point::FoldersChanged);
        let ends = matches!(outcome, FolderOutcome::Ended { .. });
        let brief = folder_host.brief(Some(outcome));
        drop(folder_host);
        self.mailbox.briefed(post, brief)?;
        Ok(!ends)
    }
}
