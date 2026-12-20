//! Fleet names, launch services, and the human's nursery.

use crate::agent::LaunchConfig;
use crate::agent::engine::Engine;
use crate::agent::index::{BuiltinIndex, Grants};
use crate::agent::location::Location;
use crate::agent::nursery::{Joined, Nursery, Teardown};
use crate::bus::{AgentAddress, Barrier, FleetBus, Publisher};
use crate::enquiry::check_name;
use crate::failure::{AgentFailure, describe_invalid_agent_name};
use crate::record::AgentId;
#[cfg(test)]
use crate::{agent::Admission, provider::Toolset};
use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;
#[cfg(test)]
use ral_core::own::TestDir;
use ral_core::process::{RootCause, SessionScope};
use ral_core::sync::LockExt;
use std::{
    collections::{BTreeMap, HashMap},
    fmt, mem,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

/// How long a helper rests before ending, unless `--helper-idle` says otherwise.
pub const HELPER_IDLE: Duration = Duration::from_hours(5);

pub(crate) struct Launch {
    pub(crate) policy: LaunchConfig,
    pub(crate) location: Location,
    /// The scratch dir every rendered prompt names.
    pub(crate) scratch: Arc<str>,
    pub(crate) recipe: Mutex<Recipe>,
    pub(crate) index: Arc<BuiltinIndex>,
    pub(crate) sessions_root: OwnDir,
    #[cfg(test)]
    pub(crate) _scratch: Option<TestDir>,
}

/// What the launch renders prompts and boots engines from; a rebind replaces both at once.
#[derive(Clone)]
pub(crate) struct Recipe {
    /// The system prompt, its scratch and grant placeholders unfilled.
    pub template: Arc<str>,
    pub(crate) engine: ral_core::protocol::FreshSession,
}

impl Launch {
    pub(crate) fn run_dir(&self) -> &OwnDir {
        &self.policy.run_dir
    }

    /// One reading of the recipe, so a session never boots from one rebind and renders another's.
    pub(crate) fn recipe(&self) -> Recipe {
        self.recipe.lock_ignore_poison().clone()
    }

    /// `template` rendered for the agent `name` with `engine`'s grant; its
    /// `parent`, `returns` and `fuel` select the verbs and sections it is taught.
    pub(crate) fn prompt_for(
        &self,
        template: &str,
        engine: &Engine,
        name: &str,
        parent: Option<&AgentAddress>,
        returns: bool,
        fuel: u32,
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
                    spawned: parent.is_some(),
                    returns,
                    allow_schedule: self.policy.allow_schedule,
                    spawns: fuel > 0,
                    roles: &self.policy.roles,
                },
                name,
            )
        })
    }
}

#[cfg(test)]
impl Launch {
    pub(crate) fn for_test() -> Self {
        let scratch = OwnDir::for_test("launch").expect("a test run directory");
        let cwd = ral_core::host::cwd().expect("a test cwd");
        Self {
            policy: LaunchConfig {
                returns: true,
                admission: Admission::Free,
                tools: Toolset::offered(false),
                ..LaunchConfig::for_test(&scratch)
            },
            location: Location::for_test(),
            scratch: Arc::from(""),
            recipe: Mutex::new(Recipe {
                template: Arc::from(""),
                engine: ral_core::protocol::FreshSession::new(ral_core::path::EnginePath::Host(
                    cwd.into_inner(),
                )),
            }),
            index: BuiltinIndex::resolve(
                ral_core::test_helper::core_shell()
                    .builtin_names()
                    .map(str::to_string)
                    .collect(),
            ),
            sessions_root: scratch.make_dir("sessions").expect("a test sessions root"),
            _scratch: Some(scratch),
        }
    }
}

/// The fleet's root scope and its named agents: all a port may reach.
pub(crate) struct Registry {
    pub(crate) root: SessionScope,
    directory: Mutex<Directory>,
}

/// Reserved names, each bound to its agent's id once born; agents by id.
#[derive(Default)]
struct Directory {
    names: HashMap<Arc<str>, Option<AgentId>>,
    agents: BTreeMap<AgentId, AgentAddress>,
}

pub(crate) struct Fleet {
    pub(crate) registry: Arc<Registry>,
    pub(crate) launch: Launch,
    pub(crate) human: Mutex<Nursery>,
    /// Every agent takes up its items through it.
    pub(crate) barrier: Arc<Barrier>,
    pub(crate) bus: Arc<Publisher>,
    feed: Mutex<Option<FleetBus>>,
}

/// A reserved directory name, removed when its owner drops.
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
}
impl Drop for Name {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let address = {
                let mut directory = registry.directory.lock_ignore_poison();
                directory
                    .names
                    .remove(&self.name)
                    .flatten()
                    .and_then(|id| directory.agents.remove(&id))
            };
            drop(address);
        }
    }
}
impl Fleet {
    pub(crate) fn new(launch: Launch) -> Arc<Self> {
        let (bus, feed) = FleetBus::session();
        Arc::new(Self {
            registry: Arc::new(Registry {
                root: SessionScope::default(),
                directory: Mutex::default(),
            }),
            launch,
            human: Mutex::default(),
            barrier: Arc::default(),
            bus,
            feed: Mutex::new(Some(feed)),
        })
    }
    pub(crate) fn take_feed(&self) -> Option<FleetBus> {
        self.feed.lock_ignore_poison().take()
    }
    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        Self::new(Launch::for_test())
    }
    pub(crate) fn adopt(&self, address: AgentAddress, thread: Joined<Teardown>) {
        self.human.lock_ignore_poison().adopt(address, thread);
    }
    pub(crate) fn join_children(&self) -> Vec<String> {
        let mut failures = Vec::new();
        loop {
            let mut children = mem::take(&mut *self.human.lock_ignore_poison());
            if children.children().next().is_none() {
                return failures;
            }
            failures.extend(children.dismiss_all());
        }
    }
}
impl Registry {
    pub(crate) fn unnamed(self: &Arc<Self>) -> Name {
        let mut directory = self.directory.lock_ignore_poison();
        let name: Arc<str> = (1..=directory.names.len() + 1)
            .map(|n| format!("agent-{n}"))
            .find(|name| !directory.names.contains_key(name.as_str()))
            .expect("a finite directory leaves an unused name")
            .into();
        directory.names.insert(name.clone(), None);
        drop(directory);
        Name {
            registry: Arc::downgrade(self),
            name,
        }
    }
    pub(crate) fn name(self: &Arc<Self>, name: &str) -> Result<Name, Unborn> {
        check_name(name).map_err(Unborn::NameMalformed)?;
        let mut directory = self.directory.lock_ignore_poison();
        if directory.names.contains_key(name) {
            return Err(Unborn::NameTaken(name.to_string()));
        }
        let name: Arc<str> = name.into();
        directory.names.insert(name.clone(), None);
        drop(directory);
        Ok(Name {
            registry: Arc::downgrade(self),
            name,
        })
    }
    pub(crate) fn bind(&self, name: &Name, address: &AgentAddress) {
        let mut directory = self.directory.lock_ignore_poison();
        let reserved = directory
            .names
            .get_mut(&name.name)
            .expect("a name is reserved before binding");
        assert!(reserved.is_none(), "a reserved name is bound once");
        *reserved = Some(address.id());
        directory.agents.insert(address.id(), address.clone());
    }
    pub(crate) fn resolve(&self, name: &str) -> Option<AgentAddress> {
        let address = {
            let directory = self.directory.lock_ignore_poison();
            let id = (*directory.names.get(name)?)?;
            directory.agents.get(&id).cloned()
        };
        address.filter(AgentAddress::is_live)
    }
    pub(crate) fn get(&self, id: AgentId) -> Option<AgentAddress> {
        let address = self.directory.lock_ignore_poison().agents.get(&id).cloned();
        address.filter(AgentAddress::is_live)
    }
    /// The live agents, in id order.
    pub(crate) fn live(&self) -> Vec<AgentAddress> {
        let mut addresses = self.addresses();
        addresses.retain(AgentAddress::is_live);
        addresses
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
            .filter(|handle| handle.parent().is_none())
            .collect()
    }
    pub(crate) fn end(&self, cause: RootCause) {
        self.root.cancel(cause);
        for address in self.addresses() {
            address.end(cause.into());
        }
    }
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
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
                "an agent already bears the name '{name}': pick another, or wait for it to end. Names stay reserved through teardown; agents lists yours."
            ),
            Self::NameMalformed(name) => f.write_str(&describe_invalid_agent_name(name)),
        }
    }
}
#[cfg(test)]
mod tests;
