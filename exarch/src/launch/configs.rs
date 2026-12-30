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
    /// What was typed.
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
    fn stack(&self, files: &[Stated]) -> Result<GrantStack, String> {
        let config: Vec<_> = files.iter().filter_map(Stated::granted).collect();
        let own = ral_core::authority::sandbox::pinned_arg0();
        policy::for_invocation(&self.scratch, &self.sandbox, &config, own)
            .map_err(|why| why.plain())
    }

    /// What a yes to `text` would do, and all that the exarchate would have then: the files, the
    /// global one first, and the grant.
    fn weigh(
        &self,
        of: ConfigFile,
        text: &str,
    ) -> Result<(Weighed, Vec<Stated>, GrantStack), String> {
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
        let ceiling = self.stack(&stated)?;
        Ok((weighed, stated, ceiling))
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
        let reads = self.stack(&self.account_store.stated()?)?;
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

    /// Answer what `agent` proposed in `line`, doing it at a yes. The last line of the answer, or
    /// `None` if the answer is void.
    ///
    /// # Errors
    /// It waits no longer, or the run could not record it.
    pub(super) fn answer(
        &self,
        fleet: &Fleet,
        id: ActionId,
        (agent, line): (AgentId, u64),
        yes: bool,
    ) -> Result<Option<u64>, String> {
        // Read before `judge` takes it, and asked for only if `judge` writes.
        let asked = (fleet.log.proposal(agent)).filter(|(at, _)| *at == line);
        let answer = UserAction::Answer { line, yes };
        let judged = fleet.log.judge(id, agent, answer);
        let Some(said) = judged.map_err(|why| why.to_string())? else {
            return Ok(None);
        };
        if !yes {
            return Ok(Some(said));
        }
        let (_, proposal) = asked.expect("`judge` wrote for the proposal of `line`");
        let of = proposal.of;
        let told = match self.change(&proposal, fleet) {
            Ok(()) => format!(
                "[EXARCH // The person said yes to your change of {of}: go on. What it does: {}]",
                proposal.does.join(" ")
            ),
            Err(why) => {
                (fleet.log.live()).trouble(format!("your yes to a change of {of}: {why}"));
                format!(
                    "[EXARCH // The person said yes to your change of {of}, but it does not hold: \
                     {why}]"
                )
            }
        };
        // A line that cannot be written has failed the run, which says so itself.
        let made = fleet.log.answered(agent, said, told).ok().flatten();
        Ok(made.or(Some(said)))
    }

    /// Do what the person was shown, to the file that was shown: the grant first, so that nothing
    /// is written that cannot hold.
    fn change(&self, proposal: &Proposal, fleet: &Fleet) -> Result<(), String> {
        let _lock = self.account_store.keychain.lock()?;
        let Proposal { of, file, text, .. } = proposal;
        // A resume with `--base` that finds the folder gone works in the one where it is begun.
        if shown(change::place(self.product.app, *of, &self.sandbox.cwd)?) != *file {
            return Err(format!(
                "it was for {file}, which is not this exarchate's now, so nothing was written: \
                 ask again"
            ));
        }
        let (weighed, stated, ceiling) = self.weigh(*of, text)?;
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
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
