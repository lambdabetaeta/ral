//! A yes to a change of a config file changes the grant of every agent that lives.

use crate::agent::fleet::Fleet;
use crate::agent::{Agent, EngineState};
use crate::mcp::Address;
use crate::record::LocalTranscript;
use ral_core::authority::grant::value::Server;
use ral_core::authority::policy::GrantStack;
use ral_core::environ::EnvVars;
use ral_core::protocol::probe::Grants;
use ral_core::sync::LockExt;

impl Fleet {
    /// Have every shell lie on `ceiling` from its next command on.
    pub(crate) fn renew(&self, ceiling: GrantStack) {
        self.launch.recipe.lock_ignore_poison().engine.ceiling = ceiling;
    }

    /// Whether the grant that the exarchate now has lets `server` be called.
    pub(crate) fn reaches(&self, server: &Address) -> bool {
        let recipe = self.launch.recipe.lock_ignore_poison();
        let server = Server::Mcp(server.to_string());
        Grants::of(&recipe.engine.ceiling, &EnvVars::default()).reaches(server)
    }
}

impl Agent {
    /// Lay the grant that the exarchate now has under this agent's shell, below its own narrowings.
    ///
    /// # Errors
    /// Why the shell can run nothing now.
    pub(super) fn take_grant(&mut self) -> Result<(), String> {
        let launch = &self.fleet.launch;
        let (Some(_), EngineState::Live { engine }) = (&launch.policy.propose, &mut self.state)
        else {
            return Ok(());
        };
        (engine.lay(&launch.recipe().engine.ceiling, self.body.log.grants())).map_err(|why| {
            format!(
                "ral: this command did not run. The person changed the config, and the new grant \
                 cannot be laid under this shell: {why}\n"
            )
        })
    }

    /// What tells this agent of a grant, where that is news to its prompt or to what it was told last.
    pub(super) fn new_grant(&self) -> Option<LocalTranscript> {
        let policy = &self.fleet.launch.policy;
        let _ = policy.propose.as_ref()?;
        let grants = self.live_engine()?.grants();
        let grant = crate::prompt::grant_section(grants);
        let servers: Vec<_> = (policy.mcp_servers)()
            .iter()
            .map(ToString::to_string)
            .filter(|server| grants.reaches(Server::Mcp(server.clone())))
            .collect();
        let context = self.body.log.context();
        let briefed = context.briefed();
        let lists = |what: &String| context.system().contains(what);
        if briefed.is_none() && lists(&grant) && servers.iter().all(lists) {
            return None;
        }
        let servers = if servers.is_empty() {
            "none".into()
        } else {
            servers.join(", ")
        };
        let text = format!(
            "[EXARCH // The person changed a config file, and with it your grant. What stands \
             here holds in place of what your prompt says.\n\nMCP servers that you may call: \
             {servers}.\n\n{grant}]"
        );
        (briefed != Some(&text)).then_some(LocalTranscript::Briefed { text })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
