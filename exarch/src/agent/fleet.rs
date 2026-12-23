//! Fleet names, launch services, and the human's nursery.

use crate::agent::LaunchConfig;
use crate::agent::engine::Engine;
use crate::agent::index::{BuiltinIndex, Grants};
use crate::agent::location::Location;
use crate::agent::nursery::{Joined, Nursery};
use crate::bus::{AgentAddress, AgentIdentity, Answers, FleetBus, Publisher, Run};
use crate::enquiry::check_name;
use crate::failure::{AgentFailure, describe_invalid_agent_name};
use crate::record::{AgentId, Cause, Unavailable};
use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;
use ral_core::process::{CancelCause, RootCause, SessionScope};
use ral_core::protocol::{FreshSession, Origin, RecordedGrants};
use ral_core::sync::LockExt;
use std::{
    collections::{BTreeMap, HashMap},
    fmt, mem,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

/// How long a helper rests before ending, unless `--helper-idle` says otherwise.
pub const HELPER_IDLE: Duration = Duration::from_hours(5);

pub(crate) struct Launch {
    pub(crate) policy: LaunchConfig,
    pub(crate) location: Location,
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

    pub(crate) fn root(
        &self,
        id: AgentId,
        name: Arc<str>,
        scope: &SessionScope,
    ) -> Arc<AgentIdentity> {
        Arc::new(AgentIdentity {
            id,
            name,
            fuel: self.policy.fuel,
            home: scope.child(),
            answers: Answers::Human {
                admission: self.policy.admission,
                returns: self.policy.returns,
            },
        })
    }

    pub(crate) fn helper(
        &self,
        parent: &Arc<AgentIdentity>,
        id: AgentId,
        name: Arc<str>,
    ) -> Arc<AgentIdentity> {
        Arc::new(AgentIdentity {
            id,
            name,
            fuel: parent.fuel.saturating_sub(1),
            home: parent.home.child(),
            answers: Answers::Parent {
                parent: Arc::clone(parent),
                idle: self.policy.helper_idle,
            },
        })
    }

    pub(crate) fn prompt_for(
        &self,
        template: &str,
        engine: &Engine,
        who: &AgentIdentity,
    ) -> Result<String, Disconnect> {
        let own = crate::prompt::with_grant(
            &template.replace(crate::prompt::SCRATCH_PLACEHOLDER, &self.scratch),
            &engine.read(|t| t.grants())?,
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

/// The names and scopes exist before there is a writer; the fleet is not yet live.
pub(crate) struct PreparedFleet {
    pub(crate) launch: Launch,
    pub(super) registry: Arc<Registry>,
    pub(super) bus: Arc<Publisher>,
    feed: FleetBus,
}

impl PreparedFleet {
    pub(super) fn new(launch: Launch) -> Self {
        let (bus, feed) = FleetBus::session();
        Self {
            registry: Arc::new(Registry {
                root: SessionScope::default(),
                directory: Mutex::default(),
                log: OnceLock::new(),
            }),
            launch,
            bus,
            feed,
        }
    }

    pub(super) fn install(self, log: Arc<Run>) -> Arc<Fleet> {
        assert!(self.registry.log.set(log.clone()).is_ok());
        Arc::new(Fleet {
            registry: self.registry,
            launch: self.launch,
            log,
            human: Mutex::default(),
            bus: self.bus,
            feed: Mutex::new(Some(self.feed)),
            #[cfg(test)]
            panic_on_run: Mutex::default(),
            #[cfg(test)]
            fixture: OnceLock::new(),
        })
    }
}

/// The fleet's root scope, seals and directory: all a port may reach.
pub(crate) struct Registry {
    pub(crate) root: SessionScope,
    directory: Mutex<Directory>,
    log: OnceLock<Arc<Run>>,
}

#[derive(Default)]
struct Directory {
    names: HashMap<Arc<str>, Reservation>,
    agents: BTreeMap<AgentId, AgentAddress>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Reservation {
    #[default]
    Unbound,
    Live(AgentId),
    /// Its holder is gone; the name frees once the close is certified.
    Retiring(AgentId),
}

impl Reservation {
    fn id(self) -> Option<AgentId> {
        match self {
            Self::Unbound => None,
            Self::Live(id) | Self::Retiring(id) => Some(id),
        }
    }
}

pub(crate) struct Fleet {
    pub(crate) registry: Arc<Registry>,
    pub(crate) launch: Launch,
    pub(crate) log: Arc<Run>,
    pub(crate) human: Mutex<Nursery>,
    pub(crate) bus: Arc<Publisher>,
    feed: Mutex<Option<FleetBus>>,
    #[cfg(test)]
    pub(super) panic_on_run: Mutex<Vec<AgentId>>,
    #[cfg(test)]
    pub(super) fixture: OnceLock<Mutex<crate::bus::AgentMailbox>>,
}

#[must_use = "a name is reserved only until it is dropped"]
pub(crate) struct Name {
    registry: Weak<Registry>,
    name: Arc<str>,
}

impl Name {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn as_arc(&self) -> &Arc<str> {
        &self.name
    }

    pub(super) fn attempt(&self, id: AgentId) {
        let registry = self.registry.upgrade().expect("a birth belongs to a fleet");
        let previous = mem::replace(
            registry
                .directory
                .lock_ignore_poison()
                .names
                .get_mut(&self.name)
                .expect("reserved name"),
            Reservation::Live(id),
        );
        assert!(previous == Reservation::Unbound);
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let id = {
            let mut directory = registry.directory.lock_ignore_poison();
            let reservation = directory.names.get_mut(&self.name).expect("reserved name");
            let id = reservation.id();
            match id {
                Some(id) => *reservation = Reservation::Retiring(id),
                None => {
                    directory.names.remove(&self.name);
                }
            }
            id
        };
        if let Some(id) = id {
            registry.reclaim(&self.name, id);
        }
    }
}

impl Fleet {
    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        use crate::bus::{Admission, AgentMailbox};
        use crate::record::{Decision, Selected, Started};
        let scratch = OwnDir::for_test("fixture-fleet").expect("fixture run directory");
        let cwd = ral_core::host::cwd().expect("fixture cwd");
        let prepared = PreparedFleet::new(Launch {
            policy: LaunchConfig {
                admission: Admission::Free,
                ..LaunchConfig::for_test(&scratch)
            },
            location: Location::for_test(),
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
            &prepared.registry.root,
            prepared.bus.clone(),
            Decision::Found {
                started: Started {
                    name: name.clone(),
                    selected: Selected::for_test("test-model"),
                    grants: RecordedGrants::default(),
                },
                resumable: false,
                system: String::new(),
            },
        )
        .expect("fixture founding line");
        let fleet = prepared.install(log);
        let who = fleet
            .launch
            .root(founder, name.as_str().into(), &fleet.registry.root);
        let mailbox = AgentMailbox::new(who, Arc::clone(&fleet.log));
        fleet
            .log
            .emitter(founder)
            .attach(name, None, None, mailbox.address().scope_node())
            .expect("fixture founder attaches");
        assert!(fleet.fixture.set(Mutex::new(mailbox)).is_ok());
        fleet
    }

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

impl Registry {
    fn reclaim(&self, name: &str, id: AgentId) {
        if !self.log.get().is_some_and(|log| {
            log.name_releasable(id) || (!log.has_head(id) && log.check_available().is_ok())
        }) {
            return;
        }
        let address = {
            let mut directory = self.directory.lock_ignore_poison();
            if directory.names.get(name) == Some(&Reservation::Retiring(id)) {
                directory.names.remove(name);
                directory.agents.remove(&id)
            } else {
                None
            }
        };
        drop(address);
    }

    fn reclaim_retired(&self) {
        let retired: Vec<_> = self
            .directory
            .lock_ignore_poison()
            .names
            .iter()
            .filter_map(|(name, &r)| match r {
                Reservation::Retiring(id) => Some((name.clone(), id)),
                Reservation::Unbound | Reservation::Live(_) => None,
            })
            .collect();
        for (name, id) in retired {
            self.reclaim(&name, id);
        }
    }

    pub(crate) fn unnamed(self: &Arc<Self>) -> Name {
        self.reclaim_retired();
        let mut directory = self.directory.lock_ignore_poison();
        let name: Arc<str> = (1..=directory.names.len() + 1)
            .map(|n| format!("agent-{n}"))
            .find(|name| !directory.names.contains_key(name.as_str()))
            .expect("a finite directory leaves an unused name")
            .into();
        directory.names.insert(name.clone(), Reservation::default());
        drop(directory);
        Name {
            registry: Arc::downgrade(self),
            name,
        }
    }

    pub(crate) fn name(self: &Arc<Self>, name: &str) -> Result<Name, Unborn> {
        check_name(name).map_err(Unborn::NameMalformed)?;
        self.reclaim_retired();
        let mut directory = self.directory.lock_ignore_poison();
        if directory.names.contains_key(name) {
            return Err(Unborn::NameTaken(name.to_owned()));
        }
        let name: Arc<str> = name.into();
        directory.names.insert(name.clone(), Reservation::default());
        drop(directory);
        Ok(Name {
            registry: Arc::downgrade(self),
            name,
        })
    }

    pub(super) fn bind(&self, name: &Name, address: &AgentAddress) {
        let mut directory = self.directory.lock_ignore_poison();
        assert_eq!(directory.names[&name.name].id(), Some(address.id()));
        let previous = directory.agents.insert(address.id(), address.clone());
        drop(directory);
        assert!(previous.is_none());
    }

    pub(crate) fn resolve(&self, name: &str) -> Option<AgentAddress> {
        let address = {
            let directory = self.directory.lock_ignore_poison();
            let id = directory.names.get(name)?.id()?;
            directory.agents.get(&id).cloned()
        };
        address.filter(AgentAddress::is_live)
    }

    pub(crate) fn get(&self, id: AgentId) -> Option<AgentAddress> {
        self.directory.lock_ignore_poison().agents.get(&id).cloned()
    }

    pub(crate) fn live(&self) -> Vec<AgentAddress> {
        self.addresses()
            .into_iter()
            .filter(AgentAddress::is_live)
            .collect()
    }

    pub(super) fn addresses(&self) -> Vec<AgentAddress> {
        self.directory
            .lock_ignore_poison()
            .agents
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn human_children(&self) -> Vec<AgentAddress> {
        self.live()
            .into_iter()
            .filter(|address| address.parent().is_none())
            .collect()
    }

    /// Return once every line through `line` is durable.
    pub(crate) fn certify(&self, line: u64) -> Result<(), Unavailable> {
        self.log.get().ok_or(Unavailable::Ended)?.certify(line)
    }

    pub(crate) fn exit_root(&self, root: AgentId, cause: Cause) {
        if let Some(run) = self.log.get() {
            run.seal_root(root, cause);
        }
        if let Some(address) = self.get(root) {
            address.scope_node().cancel(CancelCause::Cancelled);
        }
        if let Some(run) = self.log.get() {
            run.wake();
        }
        crate::crash::hit(crate::crash::Point::RootCut);
    }

    pub(crate) fn exit_run(&self, cause: RootCause) {
        self.root.cancel(cause);
        if let Some(run) = self.log.get() {
            run.seal_run();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.reclaim_retired();
        self.directory.lock_ignore_poison().names.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unborn {
    NameTaken(String),
    NameMalformed(String),
}

impl Unborn {
    pub(crate) fn failure(self) -> AgentFailure {
        match self {
            Self::NameTaken(name) => AgentFailure::NameTaken(name),
            Self::NameMalformed(name) => AgentFailure::NameMalformed(name),
        }
    }
}

impl fmt::Display for Unborn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameTaken(name) => write!(
                f,
                "an agent already bears the name '{name}': pick another, or wait for its certified close and teardown."
            ),
            Self::NameMalformed(name) => f.write_str(&describe_invalid_agent_name(name)),
        }
    }
}

#[cfg(test)]
mod tests;
