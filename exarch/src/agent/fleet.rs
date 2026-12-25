//! Launch services, and the human's nursery.

use crate::agent::LaunchConfig;
use crate::agent::engine::Engine;
use crate::agent::factory::Factory;
use crate::agent::index::{BuiltinIndex, Grants};
use crate::agent::nursery::{Joined, Nursery};
use crate::bus::{AgentAddress, AgentIdentity, Answers, FleetBus, Publisher, Run};
use crate::record::AgentId;
use ral_core::carrier::Unanswered;
use ral_core::own::OwnDir;
use ral_core::process::{Scope, SessionScope};
use ral_core::protocol::{FreshSession, Origin, RecordedGrants};
use ral_core::sync::LockExt;
#[cfg(test)]
use std::sync::OnceLock;
use std::{
    mem,
    sync::{Arc, Mutex},
    time::Duration,
};

/// How long a helper rests before ending, unless `--helper-idle` says otherwise.
pub const HELPER_IDLE: Duration = Duration::from_hours(5);

pub(crate) struct Launch {
    pub(crate) policy: LaunchConfig,
    pub(crate) factory: Arc<dyn Factory>,
    pub(crate) scratch: Arc<str>,
    pub(crate) recipe: Mutex<Recipe>,
    pub(crate) index: Arc<BuiltinIndex>,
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
    pub(crate) fn run_dir(&self) -> &OwnDir {
        &self.policy.run_dir
    }

    pub(crate) fn recipe(&self) -> Recipe {
        self.recipe.lock_ignore_poison().clone()
    }

    pub(crate) fn root(&self, id: AgentId, name: Arc<str>, scope: &Scope) -> Arc<AgentIdentity> {
        let answers = Answers::Human {
            admission: self.policy.admission,
            returns: self.policy.returns,
        };
        AgentIdentity::new(id, name, self.policy.fuel, scope, answers)
    }

    pub(crate) fn helper(
        &self,
        parent: &Arc<AgentIdentity>,
        id: AgentId,
        name: Arc<str>,
    ) -> Arc<AgentIdentity> {
        let answers = Answers::Parent {
            parent: Arc::clone(parent),
            idle: self.policy.helper_idle,
        };
        let fuel = parent.fuel.saturating_sub(1);
        AgentIdentity::new(id, name, fuel, parent.home(), answers)
    }

    pub(crate) fn prompt_for(
        &self,
        template: &str,
        engine: &Engine,
        who: &AgentIdentity,
        within: Option<&Scope>,
    ) -> Result<String, Unanswered> {
        let own = crate::prompt::with_grant(
            &template.replace(crate::prompt::SCRATCH_PLACEHOLDER, &self.scratch),
            &engine.read(within, |t| t.grants())?,
        );
        Ok(if self.policy.tools.is_empty() {
            own
        } else {
            self.index.apply(
                &own,
                &Grants {
                    spawned: who.parent().is_some(),
                    returns: who.returns(),
                    spawns: who.fuel > 0,
                    roles: &self.policy.roles,
                },
                &who.name,
            )
        })
    }
}

/// The launch and its scope exist before there is a writer; the fleet is not yet live.
pub(crate) struct PreparedFleet {
    pub(crate) launch: Launch,
    pub(super) scope: SessionScope,
    pub(super) publisher: Arc<Publisher>,
    feed: FleetBus,
}

impl PreparedFleet {
    pub(super) fn new(launch: Launch) -> Self {
        let (publisher, feed) = FleetBus::session();
        Self {
            launch,
            scope: SessionScope::default(),
            publisher,
            feed,
        }
    }

    pub(super) fn install(self, log: Arc<Run>) -> (Arc<Fleet>, FleetBus) {
        let fleet = Arc::new(Fleet {
            launch: self.launch,
            log,
            human: Mutex::default(),
            #[cfg(test)]
            feed: Mutex::default(),
            #[cfg(test)]
            panic_on_run: Mutex::default(),
            #[cfg(test)]
            fixture: OnceLock::new(),
        });
        (fleet, self.feed)
    }
}

pub(crate) struct Fleet {
    pub(crate) launch: Launch,
    pub(crate) log: Arc<Run>,
    pub(crate) human: Mutex<Nursery>,
    /// The feed of a fleet no host assembled.
    #[cfg(test)]
    pub(super) feed: Mutex<Option<FleetBus>>,
    #[cfg(test)]
    pub(super) panic_on_run: Mutex<Vec<AgentId>>,
    #[cfg(test)]
    pub(super) fixture: OnceLock<Mutex<crate::bus::AgentMailbox>>,
}

impl Fleet {
    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        use super::LaunchEngine;
        use crate::bus::{Admission, AgentMailbox};
        use crate::record::{Decision, Selected, Started};
        let scratch = OwnDir::for_test("fixture-fleet").expect("fixture run directory");
        let cwd = ral_core::host::cwd().expect("fixture cwd");
        let prepared = PreparedFleet::new(Launch {
            policy: LaunchConfig {
                admission: Admission::Free,
                ..LaunchConfig::for_test(&scratch)
            },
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
            _scratch: Some(scratch),
        });
        let founder = super::build::FIRST_ID;
        let name = "fixture".to_owned();
        let (log, _) = Run::found(
            prepared.launch.run_dir(),
            &prepared.scope,
            prepared.publisher.clone(),
            Decision::Found {
                started: Started {
                    name: name.clone(),
                    selected: Selected::for_test("test-model"),
                    grants: RecordedGrants::default(),
                    began: None,
                },
                resumable: false,
                place: None,
                returns: false,
                machine: false,
                system: String::new(),
            },
        )
        .expect("fixture founding line");
        let (fleet, feed) = prepared.install(log);
        *fleet.feed.lock_ignore_poison() = Some(feed);
        let who = fleet
            .launch
            .root(founder, name.as_str().into(), fleet.log.scope());
        let mailbox = AgentMailbox::new(who, Arc::clone(&fleet.log));
        mailbox
            .emitter()
            .attach()
            .expect("fixture founder attaches");
        assert!(fleet.fixture.set(Mutex::new(mailbox)).is_ok());
        fleet
    }

    #[cfg(test)]
    pub(crate) fn take_feed(&self) -> Option<FleetBus> {
        self.feed.lock_ignore_poison().take()
    }

    pub(crate) fn adopt(&self, address: AgentAddress, thread: Joined) {
        self.human.lock_ignore_poison().adopt(address, thread);
    }

    pub(crate) fn join_children(&self) -> Vec<String> {
        let mut failures = Vec::new();
        loop {
            let mut children = mem::take(&mut *self.human.lock_ignore_poison());
            if children.children().next().is_none() {
                return failures;
            }
            failures.extend(children.join_all());
        }
    }
}

#[cfg(test)]
mod tests;
