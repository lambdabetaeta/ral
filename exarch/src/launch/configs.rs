//! The config files of an exarchate with its shells here, and what a yes to a change of them does.

use crate::account_store::AccountStore;
use crate::agent::fleet::Fleet;
use crate::agent_directory::{ActionId, UserAction};
use crate::config::change::{self, Weighed};
use crate::config::{self, Endpoint, Stated};
use crate::policy::{self, Sandbox};
use crate::product::Product;
use crate::provider::ProviderStores;
use crate::record::{AgentId, ConfigFile, Proposal};
use ral_core::authority::policy::{Baseline, GrantStack};
use ral_core::path::{shown, whereabouts};
use ral_core::sync::LockExt as _;

pub(super) struct Configs {
    pub(super) product: &'static Product,
    /// What the exarchate has now.
    pub(super) sandbox: Sandbox,
    pub(super) scratch: String,
    pub(super) baseline: Baseline,
    pub(super) account_store: AccountStore,
    pub(super) stores: ProviderStores,
}

fn providers(stated: &Stated) -> impl Iterator<Item = (&String, &Endpoint)> {
    stated.says.settings.providers.iter()
}

impl Configs {
    fn stack(&self, sandbox: &Sandbox) -> Result<GrantStack, String> {
        let own = ral_core::authority::sandbox::pinned_arg0();
        policy::for_invocation(&self.scratch, sandbox, own).map_err(|why| why.plain())
    }

    /// What a yes to `text` would do, and all that the exarchate would have then: the files, the
    /// global one first, and the grant.
    fn weigh(
        &self,
        of: ConfigFile,
        text: &str,
    ) -> Result<(Weighed, Vec<Stated>, Sandbox, GrantStack), String> {
        let (app, folder) = (self.product.app, &self.sandbox.cwd);
        let global = change::place(app, ConfigFile::Global, folder)?;
        let (mut ours, mut other): (Vec<_>, Vec<_>) = (self.account_store.stated()?.into_iter())
            .partition(|held| (held.path == global) == (of == ConfigFile::Global));
        let held = ours.pop();
        let weighed = change::weigh(app, of, folder, text, held.as_ref(), &self.sandbox.base)?;
        // The files may contradict each other, and so may what the next start reads, for another
        // exarchate may have changed the other.
        let (now, other) = (Some(weighed.now.clone()), other.pop());
        let all = |files: [Option<Stated>; 2]| files.into_iter().flatten().collect::<Vec<_>>();
        let (next, stated) = match of {
            ConfigFile::Global => {
                let project = change::approved(app.existing_project(folder.as_path())?.as_ref())?;
                (all([now.clone(), project]), all([now, other]))
            }
            ConfigFile::Project => {
                let global = config::global(app, self.product.config_label)?;
                (all([global, now.clone()]), all([other, now]))
            }
        };
        for files in [&next, &stated] {
            AccountStore::of(app, Ok(files.clone())).settings()?;
        }
        let sandbox = Sandbox {
            config: stated.iter().filter_map(Stated::granted).collect(),
            ..self.sandbox.clone()
        };
        let ceiling = self.stack(&sandbox)?;
        Ok((weighed, stated, sandbox, ceiling))
    }

    /// What a yes would do.
    ///
    /// # Errors
    /// Why nobody is asked.
    pub(super) fn propose(
        &self,
        of: ConfigFile,
        text: String,
        rationale: String,
        model: String,
    ) -> Result<Proposal, String> {
        let file = change::place(self.product.app, of, &self.sandbox.cwd)?;
        let at = whereabouts(&file).map_err(|why| why.to_string())?;
        let reads = self.stack(&self.sandbox)?;
        // First, since a refusal may quote names of that file.
        if !reads.read_region(&self.baseline).reaches(&at) {
            return Err(
                "your grant does not let you read that file, and the log would show it".into(),
            );
        }
        let (Weighed { was, does, .. }, ..) = self.weigh(of, &text)?;
        Ok(Proposal {
            model,
            of,
            file: shown(&file),
            was,
            text,
            does,
            rationale,
        })
    }

    /// Answer what `agent` proposed in `line`, doing it at a yes. The answer's line.
    ///
    /// # Errors
    /// It waits no longer, or the run could not record it.
    pub(super) fn answer(
        &mut self,
        fleet: &Fleet,
        id: ActionId,
        (agent, line): (AgentId, u64),
        yes: bool,
    ) -> Result<Option<u64>, String> {
        let asked = (fleet.log.proposal(agent)).filter(|(at, _)| *at == line);
        let (_, proposal) = asked.ok_or(
            "that change was answered already, or another took its place; nothing was done",
        )?;
        let of = proposal.of;
        let done = yes.then(|| self.change(&proposal, fleet)).transpose();
        let told = match &done {
            Ok(Some(_)) => format!(
                "The person said yes to your change of {of}, and it holds from your next command: \
                 go on. What it does: {}",
                proposal.does.join(" ")
            ),
            Ok(None) => format!("The person said no to your change of {of}."),
            Err(why) => {
                (fleet.log.live()).trouble(format!("your yes to a change of {of}: {why}"));
                format!("The person said yes to your change of {of}, but it does not hold: {why}")
            }
        };
        let sandbox = done.ok().flatten();
        let changed = sandbox.is_some();
        let answer = UserAction::Answer {
            line,
            sandbox,
            told,
        };
        (fleet.log.judge(id, agent, answer)).map_err(|why| {
            if changed {
                format!("{of} is changed, but the log does not say so: {why}")
            } else {
                why.to_string()
            }
        })
    }

    /// Do what the person was shown: the grant first, so that nothing is written that cannot hold.
    fn change(&mut self, proposal: &Proposal, fleet: &Fleet) -> Result<Sandbox, String> {
        let _lock = self.account_store.keychain.lock()?;
        let Proposal { of, text, .. } = proposal;
        let (weighed, stated, sandbox, ceiling) = self.weigh(*of, text)?;
        if (&weighed.was, &weighed.does) != (&proposal.was, &proposal.does) {
            return Err(
                "a config file, or what was approved of one, is another since it was asked, so \
                 nothing was written: ask again"
                    .into(),
            );
        }
        let had = self.account_store.stated()?;
        change::write(self.product.app, *of, &self.sandbox.cwd, text, &weighed.now)?;
        fleet.renew(ceiling);
        let store = self.stores.store.lock_ignore_poison();
        for (name, had) in had.iter().flat_map(providers) {
            if !(stated.iter().flat_map(providers)).any(|now| now == (name, had)) {
                store.suspend(name);
            }
        }
        drop(store);
        self.account_store.restate(Ok(stated));
        self.sandbox = sandbox.clone();
        Ok(sandbox)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
