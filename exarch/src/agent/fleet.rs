//! Launch services, and the agents' threads.

use crate::agent::LaunchConfig;
use crate::agent::engine::Engine;
use crate::agent::factory::Factory;
use crate::agent::index::BuiltinIndex;
use crate::exarchate::{AgentIdentity, Exarchate, ReportsTo};
use crate::failure::panicked;
use crate::mcp::Address;
use crate::record::AgentId;
use ral_core::authority::grant::value::Server;
use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;
use ral_core::process::{Scope, SessionScope};
use ral_core::protocol::probe::Grants;
use ral_core::protocol::{FreshSession, Origin, RecordedGrants};
use ral_core::sync::LockExt;
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::OnceLock;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::Duration,
};

/// How long an agent that another started stays quiesced before ending, unless told otherwise.
pub const AGENT_IDLE: Duration = Duration::from_hours(5);

pub(crate) struct Launch {
    pub(crate) policy: LaunchConfig,
    pub(crate) factory: Arc<dyn Factory>,
    pub(crate) scratch: Arc<str>,
    pub(crate) recipe: Mutex<Recipe>,
    pub(crate) index: Arc<BuiltinIndex>,
    /// Every agent's thread until it is joined. Never locked with the exarchate.
    pub(super) threads: Mutex<BTreeMap<AgentId, (Arc<AgentIdentity>, ChildThread)>>,
    #[cfg(test)]
    pub(crate) _scratch: Option<ral_core::own::TestDir>,
}

/// The engine specification and prompt template are replaced together on rebind.
#[derive(Clone)]
pub(crate) struct Recipe {
    pub(crate) template: Arc<str>,
    pub(crate) engine: FreshSession,
}

impl Recipe {
    pub(crate) fn fresh(&self, recorded: RecordedGrants, console: bool) -> Origin {
        Origin::Fresh(FreshSession {
            recorded,
            console,
            ..self.engine.clone()
        })
    }
}

impl Launch {
    pub(crate) fn dir(&self) -> &OwnDir {
        &self.policy.dir
    }

    pub(crate) fn adopt(&self, who: Arc<AgentIdentity>, thread: ChildThread) {
        drop((self.threads.lock_ignore_poison()).insert(who.id, (who, thread)));
    }

    pub(crate) fn recipe(&self) -> Recipe {
        self.recipe.lock_ignore_poison().clone()
    }

    /// Boot an engine as the launch's first, under an agent's `recorded` grants.
    pub(crate) fn boot(
        &self,
        recorded: RecordedGrants,
        console: bool,
        within: &Scope,
    ) -> Result<Engine, Disconnect> {
        (self.factory).make(self.recipe().fresh(recorded, console), within)
    }

    pub(crate) fn root(&self, id: AgentId, name: Arc<str>, scope: &Scope) -> Arc<AgentIdentity> {
        let reports_to = ReportsTo::Human {
            returns: self.policy.returns,
        };
        AgentIdentity::new(id, name, self.policy.fuel, scope, reports_to)
    }

    pub(crate) fn helper(
        &self,
        parent: &Arc<AgentIdentity>,
        id: AgentId,
        name: Arc<str>,
        listens: bool,
    ) -> Arc<AgentIdentity> {
        let above = Arc::clone(parent);
        // What strangers wrote starts nobody.
        let (reports_to, fuel) = if listens {
            (ReportsTo::Listener(above), 0)
        } else {
            let idle = self.policy.agent_idle;
            let parent_of = ReportsTo::Parent {
                parent: above,
                idle,
            };
            (parent_of, parent.fuel.saturating_sub(1))
        };
        AgentIdentity::new(id, name, fuel, parent.home(), reports_to)
    }

    /// The MCP servers that `grants` reaches.
    pub(super) fn servers(&self, grants: &Grants) -> BTreeSet<Address> {
        let named = (self.policy.mcp_servers)().into_iter();
        named
            .filter(|server| grants.reaches(Server::Mcp(server.to_string())))
            .collect()
    }

    pub(crate) fn prompt_for(
        &self,
        template: &str,
        engine: &Engine,
        who: &AgentIdentity,
    ) -> String {
        let own = crate::prompt::with_grant(
            &template.replace(crate::prompt::SCRATCH_PLACEHOLDER, &self.scratch),
            engine.grants(),
        );
        if self.policy.tools.is_empty() {
            own
        } else {
            let servers = self.servers(engine.grants());
            (self.index).apply(&own, who, &self.policy.roles, &servers)
        }
    }
}

/// The launch and its scope exist before there is a writer; the fleet is not yet live.
pub(crate) struct PreparedFleet {
    pub(crate) launch: Launch,
    pub(super) scope: SessionScope,
}

impl PreparedFleet {
    pub(super) fn new(launch: Launch) -> Self {
        Self {
            launch,
            scope: SessionScope::of_process(),
        }
    }

    pub(super) fn install(self, exarchate: Arc<Exarchate>) -> Arc<Fleet> {
        Arc::new(Fleet {
            launch: self.launch,
            exarchate,
            #[cfg(test)]
            panic_on_run: Mutex::default(),
            #[cfg(test)]
            fixture: OnceLock::new(),
        })
    }
}

pub(crate) struct Fleet {
    pub(crate) launch: Launch,
    pub(crate) exarchate: Arc<Exarchate>,
    #[cfg(test)]
    pub(super) panic_on_run: Mutex<Vec<AgentId>>,
    #[cfg(test)]
    pub(super) fixture: OnceLock<Mutex<crate::exarchate::AgentMailbox>>,
}

impl Fleet {
    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        use super::LaunchEngine;
        use crate::exarchate::AgentMailbox;
        use crate::record::{Decision, ModelSelection, Started};
        let scratch = OwnDir::for_test("fixture-fleet").expect("fixture directory");
        let cwd = ral_core::host::cwd().expect("fixture cwd");
        let prepared = PreparedFleet::new(Launch {
            policy: LaunchConfig::for_test(&scratch),
            factory: LaunchEngine::for_test(Arc::new(
                crate::app::Scratch::for_test(crate::app::EXARCH, "fleet").expect("a test scratch"),
            ))
            .factory,
            scratch: Arc::from(""),
            recipe: Mutex::new(Recipe {
                template: Arc::from(""),
                engine: FreshSession::new(ral_core::path::EnginePath::Host(cwd.into_inner())),
            }),
            index: BuiltinIndex::resolve(Vec::new()),
            threads: Mutex::default(),
            _scratch: Some(scratch),
        });
        let root_id = super::build::FIRST_ID;
        let name = "fixture".to_owned();
        let (exarchate, _) = Exarchate::start(
            prepared.launch.dir(),
            &prepared.scope,
            Decision::Start {
                started: Started {
                    name: name.clone(),
                    selected: ModelSelection::for_test("test-model"),
                    grants: RecordedGrants::default(),
                    began: None,
                },
                tools: false,
                place: None,
                returns: false,
                machine: false,
                system: String::new(),
            },
        )
        .expect("fixture start line");
        let fleet = prepared.install(exarchate);
        let who = fleet
            .launch
            .root(root_id, name.as_str().into(), fleet.exarchate.scope());
        let mailbox = AgentMailbox::new(who, Arc::clone(&fleet.exarchate));
        mailbox.emitter().attach().expect("fixture root attaches");
        assert!(fleet.fixture.set(Mutex::new(mailbox)).is_ok());
        fleet
    }

    /// Join the threads of whom this is true: their failures.
    pub(crate) fn join(&self, of: impl Fn(&AgentIdentity) -> bool) -> Vec<String> {
        let taken: Vec<_> = (self.launch.threads.lock_ignore_poison())
            .extract_if(.., |_, (who, _)| of(who))
            .collect();
        (taken.into_iter())
            .flat_map(|(_, (_, thread))| thread.join())
            .collect()
    }

    /// Whose threads are still to be joined, of those that `parent` started, or of the roots.
    pub(crate) fn unjoined(&self, parent: Option<AgentId>) -> Vec<Arc<AgentIdentity>> {
        (self.launch.threads.lock_ignore_poison().values())
            .filter(|(who, _)| who.parent_id() == parent)
            .map(|(who, _)| Arc::clone(who))
            .collect()
    }

    pub(crate) fn join_children(&self) -> Vec<String> {
        let mut failures = Vec::new();
        while !self.unjoined(None).is_empty() {
            failures.extend(self.join(|who| who.parent().is_none()));
        }
        failures
    }
}

/// A thread yielding its teardown failures.
#[must_use]
pub(crate) struct ChildThread(Option<JoinHandle<Vec<String>>>);
impl ChildThread {
    pub(crate) fn new(thread: JoinHandle<Vec<String>>) -> Self {
        Self(Some(thread))
    }

    pub(crate) fn join(mut self) -> Vec<String> {
        let thread = self.0.take().expect("a thread is joined once");
        thread
            .join()
            .unwrap_or_else(|payload| vec![panicked(&payload)])
    }
}
impl Drop for ChildThread {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
