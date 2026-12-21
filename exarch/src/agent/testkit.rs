//! Fixtures shared by two or more `mod tests` across the crate; a helper only
//! one of them needs belongs in that file instead.

use crate::agent::build::{Parent, PreparedAgent};
use crate::agent::fleet::{Fleet, Name, Unborn};
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Admission, Agent, LaunchConfig, LaunchEngine, Prompt, TestLaunch, WireLaunch};
use crate::bus::{
    AgentAddress, AgentIdentity, AgentMailbox, FleetBus, Input, Lease, Next, Then, Unit,
};
use crate::host::Host;
use crate::provider::Toolset;
use crate::provider::scripted::Script;
use crate::provider::{Provider, ToolCall};
use crate::record::{
    AgentLog, Cause, Control, Forensic, Lineage, Memory, NonEmpty, PostId, Started, Voice,
};
use ral_core::Runtime;
use ral_core::Shell;
use ral_core::Value;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::engine::EngineDefinition;
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::{Scope, ScopeNode};
use ral_core::protocol::RecordedGrants;
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::sync::LockExt;
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use std::{borrow::Cow, io};

type Dress = Box<dyn FnOnce(&mut Shell)>;
type RuntimeDress = Box<dyn FnOnce(&mut Runtime)>;

thread_local! {
    static DRESS: std::cell::Cell<Option<Dress>> = const { std::cell::Cell::new(None) };
    static RUNTIME_DRESS: std::cell::Cell<Option<RuntimeDress>> = const { std::cell::Cell::new(None) };
}

fn dressed_runtime(
    spec: &ral_core::protocol::EngineSpec,
) -> Result<Runtime, ral_core::error::Error> {
    let mut runtime = crate::boot::engine_runtime(spec)?;
    if let Some(dress) = RUNTIME_DRESS.take() {
        dress(&mut runtime);
    }
    Ok(runtime)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "must match EngineDefinition::boot's signature, which can genuinely refuse"
)]
fn boot_dressed(
    session: &ral_core::protocol::FreshSession,
    shell: &mut Shell,
) -> Result<
    Option<ral_core::authority::policy::Grant<ral_core::authority::policy::Resolved>>,
    ral_core::error::Error,
> {
    let ceiling = crate::boot::boot_engine(session, shell)?;
    if let Some(dress) = DRESS.take() {
        dress(shell);
    }
    Ok(ceiling)
}

static DRESSED: [EngineDefinition; 1] = [EngineDefinition {
    tag: crate::shell_eval::builtins::ENGINE_TAG,
    runtime: dressed_runtime,
    boot: boot_dressed,
    resolve_profile: crate::policy::resolve_profile,
}];

/// Engine definitions for the next boot on this thread, with a customized runtime.
/// Spent on that boot, so a `/clear` reboots undressed.
pub(crate) fn dressed(runtime: impl FnOnce(&mut Runtime) + 'static) -> &'static [EngineDefinition] {
    dressed_over(runtime, |_| {})
}

/// [`dressed`], also customizing the root shell after boot.
pub(crate) fn dressed_over(
    runtime: impl FnOnce(&mut Runtime) + 'static,
    shell: impl FnOnce(&mut Shell) + 'static,
) -> &'static [EngineDefinition] {
    RUNTIME_DRESS.set(Some(Box::new(runtime)));
    DRESS.set(Some(Box::new(shell)));
    &DRESSED
}

/// Fit the next shell booted on an already-dressed [`Location::Identity`].
pub(crate) fn dress_next_shell(shell: impl FnOnce(&mut Shell) + 'static) {
    DRESS.set(Some(Box::new(shell)));
}

/// An [`Agent::for_test`] trunk whose runtime `runtime` fits out at boot.
pub(crate) fn dressed_trunk(runtime: impl FnOnce(&mut Runtime) + 'static) -> Agent {
    dressed_trunk_over(runtime, |_| {})
}

/// [`dressed_trunk`], with `shell` also fitting out its root.
pub(crate) fn dressed_trunk_over(
    runtime: impl FnOnce(&mut Runtime) + 'static,
    shell: impl FnOnce(&mut Shell) + 'static,
) -> Agent {
    Agent::for_test_with(crate::agent::TestLaunch {
        definitions: dressed_over(runtime, shell),
        ..crate::agent::TestLaunch::new("system")
    })
    .expect("dressed test trunk")
}

/// Every worker `session`'s engine holds, handles included, so a test can
/// watch one outlive the engine.
pub(crate) fn workers(session: &Agent) -> Vec<ral_core::shell::runtime::WorkerEntry> {
    ral_core::test_access::workers(session.engine().identity())
}

pub(crate) fn scripted(model: &str, script: Script) -> Arc<Provider> {
    Arc::new(Provider::scripted(model, script))
}

/// A synthetic owner without an engine or session log.
pub(crate) struct TestAgentSpec {
    pub(crate) name: String,
    pub(crate) parent: Option<AgentAddress>,
    pub(crate) returns: bool,
    pub(crate) admission: Admission,
    pub(crate) home: Option<ScopeNode>,
    pub(crate) elapsed: Duration,
    pub(crate) fuel: u32,
}

impl TestAgentSpec {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            parent: None,
            returns: false,
            admission: Admission::Free,
            home: None,
            elapsed: Duration::ZERO,
            fuel: 0,
        }
    }

    pub(crate) fn child(name: &str, parent: &AgentAddress, home: ScopeNode) -> Self {
        Self {
            parent: Some(parent.clone()),
            returns: true,
            admission: Admission::Parent {
                idle: crate::agent::fleet::HELPER_IDLE,
            },
            home: Some(home),
            fuel: parent.fuel().saturating_sub(1),
            ..Self::new(name)
        }
    }
}

pub(crate) struct TestAgent {
    pub(crate) mailbox: AgentMailbox,
    fleet: Arc<Fleet>,
    _name: Name,
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        if self.fleet.log.closed_at(self.id()).is_none() {
            self.fleet
                .registry
                .exit_root(self.root().id(), Cause::Ended);
        }
    }
}

impl std::ops::Deref for TestAgent {
    type Target = AgentAddress;

    fn deref(&self) -> &Self::Target {
        self.mailbox.address()
    }
}

/// A synthetic mailbox owner using the production name directory.
pub(crate) fn test_agent(fleet: &Arc<Fleet>, spec: TestAgentSpec) -> Result<TestAgent, Unborn> {
    let TestAgentSpec {
        name,
        parent,
        returns,
        admission,
        home,
        elapsed,
        fuel,
    } = spec;
    let reserved = fleet.registry.name(&name)?;
    let id = fleet.log.allocate().expect("test ID space");
    let started = Instant::now()
        .checked_sub(elapsed)
        .expect("test birth fits the clock");
    let default_home = || {
        parent.as_ref().map_or_else(
            || fleet.registry.root.child(),
            |parent| parent.home().child(),
        )
    };
    let home = home.unwrap_or_else(default_home);
    let mut fixture = parent.is_none().then(|| {
        fleet
            .fixture
            .get()
            .expect("a synthetic fleet has a fixture actor")
            .lock_ignore_poison()
    });
    let actor = parent
        .clone()
        .or_else(|| fixture.as_ref().map(|mailbox| mailbox.address().clone()))
        .expect("a fixture has a birth actor");
    let (take, task, lineage) = if parent.is_some() {
        (
            None,
            Some(crate::bus::AgentMessage {
                from: actor.id(),
                from_name: actor.name().to_owned(),
                text: "task".into(),
            }),
            Lineage::Helper { parent: actor.id() },
        )
    } else {
        let post = actor
            .command(crate::bus::Command::Read(crate::bus::Read::Hatch {
                memory: Memory::Amnemon,
                name: Some(name.clone()),
            }))
            .expect("fixture hatch posts");
        (Some(post), None, Lineage::New { actor: actor.id() })
    };
    reserved.attempt(id);
    let mut mailbox = None;
    let mut bind = |control, _, slot| {
        let owner = AgentMailbox::new(
            AgentIdentity {
                id,
                name: Arc::clone(reserved.as_arc()),
                started,
                parent: parent.clone(),
                fuel,
                home: home.clone(),
                admission,
                returns,
                journal: fleet.log.emitter(id),
                barrier: fleet.barrier.clone(),
            },
            control,
            slot,
        );
        fleet.registry.bind(&reserved, owner.address());
        mailbox = Some(owner);
    };
    let head = Started {
        lineage,
        name,
        selected: crate::provider::Selected::for_test("test-model"),
        grants: RecordedGrants::default(),
    };
    let rows = vec![
        Forensic::SystemNote {
            text: "synthetic fixture".into(),
        }
        .into(),
    ];
    let commit = if let Some(post) = take {
        let hand = fixture
            .as_mut()
            .expect("a synthetic root has a fixture actor")
            .drain();
        assert!(matches!(hand.front(), Some(Unit::Command(id, _)) if *id == post));
        hand.address().birth(
            head,
            id,
            task,
            Some(post),
            None,
            rows,
            String::new(),
            &mut bind,
        )
    } else {
        actor.birth(head, id, task, None, None, rows, String::new(), &mut bind)
    }
    .expect("a synthetic agent's head records");
    fleet
        .log
        .sync_through(commit.number())
        .expect("fixture head certifies");
    let mailbox = mailbox.expect("fixture was bound");
    let address = mailbox.address();
    fleet
        .log
        .emitter(id)
        .attach(
            address.name().to_owned(),
            parent.as_ref().map(AgentAddress::id),
            None,
            address.scope_node(),
        )
        .expect("fixture attaches");
    if returns && parent.is_none() {
        crate::bus::stage(vec![(
            address.clone(),
            crate::record::SeedKind::Prompt,
            "fixture".into(),
        )])
        .expect("fixture seed stages");
    }
    Ok(TestAgent {
        mailbox,
        fleet: fleet.clone(),
        _name: reserved,
    })
}

/// How many grant layers `session`'s engine shows, read through a boundary
/// probe: unlike `scope_has` it ticks no epoch and no ledger.
pub(crate) fn shown_grant_layers(session: &Agent) -> usize {
    use ral_core::carrier::Transport as _;
    session
        .engine()
        .identity()
        .grants()
        .expect("an identity engine never disconnects")
        .layers
        .len()
}

/// Whether `name` resolves, asked through a real eval — which ticks the ral
/// epoch and the binding-lease ledger, so an idle-arithmetic test must count it.
pub(crate) fn scope_has(session: &mut Agent, name: &str) -> bool {
    // Discarded, so a block- or handle-valued binding still settles on data.
    let text = session
        .ral(
            &session.mailbox.home().child(),
            &format!("let _ = ${name}"),
            5,
        )
        .text;
    if text.lines().any(|line| line == "EXIT: 0") {
        return true;
    }
    assert!(
        text.contains(&format!("undefined variable: ${name}")),
        "scope probe for `{name}` neither succeeded nor reported an undefined variable: {text}"
    );
    false
}

/// `path`'s text as `session` views it, or the refusal.
pub(crate) fn view_text(session: &mut Agent, path: &std::path::Path) -> Result<String, String> {
    let viewed = session.ral(
        &ral_core::process::SessionScope::default().child(),
        &format!(
            "view-text {} 1 5",
            ral_core::syntax::quote_word(&ral_core::path::shown(path))
        ),
        5,
    );
    if viewed.failed {
        Err(viewed.text)
    } else {
        Ok(viewed.text)
    }
}

/// Seed one closed exchange for context and transcript tests.
pub(crate) fn close_exchange(session: &mut Agent, prompt: &str, answer: &str) {
    let log = &mut session.body.log;
    log.append_user(prompt.to_string(), None, Voice::Human, None)
        .expect("a test prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(answer), None)
        .expect("a test answer");
}

/// Leave the supplied calls pending for a dispatch test.
pub(crate) fn open_tool_batch(session: &mut Agent, calls: Vec<ToolCall>) {
    let log = &mut session.body.log;
    log.append_user("run the tools".into(), None, Voice::Human, None)
        .expect("a test prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(calls), None)
        .expect("a test tool batch");
}

/// A directory for one test, deleted when the returned guard falls.  Hold the
/// guard for as long as the test needs the directory: binding only its path
/// deletes it on the spot.
pub(crate) fn tmp(tag: &str) -> TestDir {
    OwnDir::for_test(&format!("a4-{tag}")).expect("test scratch dir")
}

/// Install a fixture's choice and its client before the next request.
pub(crate) fn set_provider(session: &mut Agent, provider: Arc<Provider>) {
    session
        .mailbox
        .try_transact(|txn| {
            txn.commit(
                NonEmpty::one(Control::ModelChanged {
                    selected: provider.selected().clone(),
                }),
                vec![],
            )
        })
        .map(drop)
        .expect("a fixture's model change records");
    session.body.client = provider;
}

pub(crate) fn schedule(
    session: &mut Agent,
    trigger: crate::schedule::Trigger,
    prompt: String,
    label: String,
) {
    session
        .body
        .schedules
        .schedule(
            session.mailbox.address(),
            trigger,
            prompt,
            label,
            crate::record::ScheduleOrigin::Agent,
            Vec::new(),
        )
        .expect("a fixture's schedule records");
}

pub(crate) fn schedules(session: &Agent) -> Vec<crate::schedule::ScheduleInfo> {
    session
        .mailbox
        .transact(|txn| {
            txn.schedules()
                .iter()
                .map(|(label, schedule)| {
                    crate::schedule::ScheduleInfo::of(label, schedule, jiff::Timestamp::now())
                })
                .collect()
        })
        .expect("a fixture's available cell")
}

pub(crate) fn ral_call(id: &str, cmd: &str) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        fn_name: "ral".into(),
        fn_arguments: serde_json::json!({
            "command": cmd,
            "description": "a4 test command",
        }),
        thought_signatures: None,
    }
}

/// An owned root, not yet launched.
pub(crate) fn trunk(returns: bool) -> Agent {
    let mut cfg = TestLaunch::new("system");
    cfg.policy.returns = returns;
    Agent::for_test_with(cfg).expect("test trunk")
}

pub(crate) fn host(root: Agent) -> Host {
    let host = Host::claim(root.fleet.clone()).expect("test host claims its feed");
    super::spawn::launch_test(root).expect("test host launches its root");
    host
}

/// Claim the fleet feed of a directly driven owner.
pub(crate) fn observe(agent: &Agent) -> FleetBus {
    agent
        .fleet
        .take_feed()
        .expect("a test fleet's unclaimed feed")
}

/// Attach another directly driven log to its fleet.
pub(crate) fn attach(agent: &Agent) {
    let address = agent.address();
    if agent.seam().admit(address.scope_node()).is_err() {
        agent
            .seam()
            .attach(
                address.name().to_owned(),
                address.parent().map(AgentAddress::id),
                None,
                address.scope_node(),
            )
            .expect("test owner attaches");
    }
}

/// The toolless, conversing `--chat` root.
pub(crate) fn chat_trunk() -> Agent {
    let mut cfg = TestLaunch::new("system");
    cfg.policy.returns = false;
    cfg.policy.tools = Toolset::default();
    Agent::for_test_with(cfg).expect("chat test trunk")
}

/// An unlaunched child built from its parent's marshalled shell and narrowed grant.
pub(crate) fn marshalled_child(parent: &Agent, name: &str, grant: &str) -> Agent {
    use crate::agent::engine::Engine;
    use crate::enquiry::{Agents, Request, Start};
    use crate::record::Memory;
    use ral_core::data::FOValue;
    use ral_core::data::datum::Datum as _;
    use ral_core::error::Error;
    use ral_core::protocol::Run;
    use ral_core::source::SourceOrigin;

    struct Capture<'a> {
        fleet: &'a Fleet,
        child: Option<(Engine, Memory)>,
    }

    impl ral_core::carrier::Host for Capture<'_> {
        fn surface(&mut self, _val: &FOValue) {}

        fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error> {
            let Ok(Request::Agents(Agents::Start(Start { spec, parent }))) = Request::decode(&req)
            else {
                panic!("a start request carries its marshalled parent")
            };
            let engine = self
                .fleet
                .launch
                .location
                .make(ral_core::protocol::Origin::Child(parent))
                .expect("the parent this run marshalled");
            self.child = Some((engine, spec.memory));
            Ok(FOValue::Unit)
        }
    }

    let reserved = parent.fleet.registry.name(name).expect("a free child name");
    let mut host = Capture {
        fleet: &parent.fleet,
        child: None,
    };
    let script = format!(
        "exarch-agents `start [prompt: #'go'#, name: '{name}', type: `amnemon, \
         grant: {grant}, model: `inherit]"
    );
    let report = ral_core::carrier::dispatch_to_report(
        parent.engine().transport(),
        Run::captured(script.as_str(), SourceOrigin::named("<test>")),
        &mut host,
        None,
    )
    .expect("parent engine dispatches marshalled child start");
    let (engine, memory) = host
        .child
        .unwrap_or_else(|| panic!("the run never marshalled a child: {report:?}"));
    drive_birth(parent, reserved, engine, memory).expect("a marshalled fixture is born")
}

/// An unlaunched child of the human, born by taking a real hatch command.
pub(crate) fn human_child(
    session: &mut Agent,
    memory: Memory,
    requested: Option<String>,
) -> Result<Agent, String> {
    let fleet = session.fleet.clone();
    let name = requested
        .as_ref()
        .map_or_else(
            || Ok(fleet.registry.unnamed()),
            |name| fleet.registry.name(name),
        )
        .map_err(|why| why.to_string())?;
    let recipe = fleet.launch.recipe();
    let engine = fleet
        .launch
        .location
        .make(recipe.fresh(RecordedGrants::default(), true))
        .map_err(|why| ral_core::error::Error::from(why).plain())?;
    let actor = session.address().clone();
    let lineage = match memory {
        Memory::Amnemon => Lineage::New { actor: actor.id() },
        Memory::Mnemon => Lineage::Branch { actor: actor.id() },
    };
    let inheritance = (memory == Memory::Mnemon)
        .then(|| session.body.log.prepare_inheritance())
        .transpose()
        .map_err(|why| why.to_string())?;
    let post = actor
        .command(crate::bus::Command::Read(crate::bus::Read::Hatch {
            memory,
            name: requested,
        }))
        .map_err(|why| why.to_string())?;
    let hand = session.mailbox.drain();
    assert!(matches!(hand.front(), Some(Unit::Command(id, _)) if *id == post));
    let owner = prepare_fixture(
        &fleet,
        name,
        engine,
        lineage,
        Parent::Human,
        session.body.client.clone(),
    )?;
    bind_fixture(
        &fleet,
        (hand.address(), session.body.log.context()),
        owner,
        inheritance,
        None,
        Some(post),
    )
    .map_err(|why| why.to_string())
}

fn prepare_fixture(
    fleet: &Arc<Fleet>,
    name: Name,
    engine: super::engine::Engine,
    lineage: Lineage,
    parent: Parent<'_>,
    provider: Arc<Provider>,
) -> Result<PreparedAgent, String> {
    let id = fleet.log.allocate().map_err(|why| why.to_string())?;
    let grants = engine
        .read(|transport| transport.recorded_grants())
        .map_err(|why| why.to_string())?;
    let terms = parent.terms(&fleet.launch.policy, &fleet.registry.root);
    PreparedAgent::new(
        &fleet.launch,
        &fleet.launch.recipe(),
        name,
        id,
        lineage,
        terms,
        engine,
        provider,
        grants,
    )
    .map_err(|why| why.plain())
}

fn drive_birth(
    parent: &Agent,
    name: Name,
    engine: super::engine::Engine,
    memory: Memory,
) -> Result<Agent, String> {
    let actor = parent.address();
    let child = prepare_fixture(
        &parent.fleet,
        name,
        engine,
        Lineage::Helper { parent: actor.id() },
        Parent::of(actor),
        parent.body.client.clone(),
    )?;
    let inheritance = (memory == Memory::Mnemon)
        .then(|| parent.body.log.prepare_inheritance())
        .transpose()
        .map_err(|why| why.to_string())?;
    let task = crate::bus::AgentMessage {
        from: actor.id(),
        from_name: actor.name().to_owned(),
        text: "task".into(),
    };
    bind_fixture(
        &parent.fleet,
        (actor, parent.body.log.context()),
        child,
        inheritance,
        Some(task),
        None,
    )
    .map_err(|why| why.to_string())
}

fn bind_fixture(
    fleet: &Arc<Fleet>,
    (actor, context): (&AgentAddress, &crate::record::context::Context),
    mut prepared: PreparedAgent,
    inheritance: Option<(crate::record::Inherited, crate::record::InheritanceSeeds)>,
    task: Option<crate::bus::AgentMessage>,
    take: Option<PostId>,
) -> Result<Agent, crate::record::Unavailable> {
    let id = prepared.id;
    let parent = task.as_ref().map(|_| actor.clone());
    let (witness, seeds) = inheritance.map_or((None, None), |(witness, seeds)| {
        (Some(witness), Some(seeds))
    });
    prepared.attempt();
    let mut owner = None;
    let commit = actor.birth(
        prepared.started.clone(),
        id,
        task,
        take,
        witness.as_ref().map(|rows| (rows, context)),
        vec![
            Forensic::SystemNote {
                text: "test fixture birth".into(),
            }
            .into(),
        ],
        prepared.system.clone(),
        |state, born, initial| {
            let log = AgentLog::born(
                fleet.log.emitter(id),
                fleet.launch.run_dir(),
                &prepared.started,
                &born,
                seeds,
            );
            owner = Some(prepared.assemble(fleet.clone(), parent, log, state, initial));
        },
    )?;
    fleet.log.sync_through(commit.number())?;
    let mut owner = owner.expect("test fixture binds");
    attach(&owner);
    prepared.engine.install(owner.address(), 0);
    owner.state = super::EngineState::Live {
        engine: prepared.engine,
    };
    Ok(owner)
}

impl Agent {
    pub(crate) fn for_test(system: &str) -> io::Result<Self> {
        Self::for_test_with(TestLaunch::try_new(system)?)
    }

    pub(crate) fn for_test_with(cfg: TestLaunch) -> io::Result<Self> {
        Self::launched_for_test(cfg, None).map(|(agent, _)| agent)
    }

    pub(crate) fn born_for_test(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
    ) -> io::Result<Self> {
        let (fleet, engine) = Fleet::prepare(
            cfg,
            system,
            engine,
            &crate::ENGINE_DEFINITIONS,
            RecordedGrants::default(),
        )?;
        fleet.found(engine, provider)?.drive_found()
    }

    #[cfg(unix)]
    pub(crate) fn wire_for_test(
        cfg: TestLaunch,
        first: super::Dialled,
        factory: Arc<dyn super::Factory>,
    ) -> (Self, Arc<crate::app::Scratch>) {
        Self::launched_for_test(cfg, Some((first, factory))).expect("a wire test owner")
    }

    fn launched_for_test(
        cfg: TestLaunch,
        wire: Option<(super::Dialled, Arc<dyn super::Factory>)>,
    ) -> io::Result<(Self, Arc<crate::app::Scratch>)> {
        use ral_core::path::EnginePath;
        use ral_core::protocol::{EngineSpec, FreshSession};
        let TestLaunch {
            policy,
            system,
            grants,
            definitions,
            scratch,
        } = cfg;
        let cwd = ral_core::host::cwd().expect("a test cwd");
        let engine = match wire {
            None => LaunchEngine::Identity {
                scratch: scratch.clone(),
                cwd,
                grants,
                terminal: ral_core::io::terminal::TerminalState::default(),
            },
            Some((first, factory)) => LaunchEngine::Wire(Box::new(WireLaunch {
                first,
                factory,
                spec: EngineSpec::new(definitions[0].tag, EnginePath::Host(cwd.as_path().into())),
                session: FreshSession {
                    env: scratch.env().clone(),
                    ceiling: grants,
                    ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
                },
            })),
        };
        let (fleet, engine) = Fleet::prepare(
            policy,
            system,
            engine,
            definitions,
            RecordedGrants::default(),
        )?;
        let agent = fleet
            .found(engine, scripted("test-model", Script::new()))?
            .drive_found()?;
        Ok((agent, scratch))
    }

    pub(crate) fn seed(&self, text: String) {
        crate::bus::stage(vec![(
            self.address().clone(),
            crate::record::SeedKind::Prompt,
            text,
        )])
        .expect("test seed stages");
    }

    pub(crate) fn fresh_child(&self) -> Result<Self, String> {
        let name = self.fleet.registry.unnamed();
        self.fresh_named(name)
    }

    pub(crate) fn fresh_child_named(&self, name: &str) -> Result<Self, String> {
        let name = self
            .fleet
            .registry
            .name(name)
            .map_err(|why| why.to_string())?;
        self.fresh_named(name)
    }

    fn fresh_named(&self, name: Name) -> Result<Self, String> {
        let recipe = self.fleet.launch.recipe();
        let engine = self
            .fleet
            .launch
            .location
            .make(recipe.fresh(RecordedGrants::default(), false))
            .map_err(|why| ral_core::error::Error::from(why).plain())?;
        drive_birth(self, name, engine, Memory::Amnemon)
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        let command = crate::bus::Command::Rewrite(crate::bus::Rewrite::Clear);
        self.address()
            .command(command)
            .map_err(|why| why.to_string())?;
        let decision = {
            let owing = self.owing();
            let Next::Hand(mut hand) = self
                .mailbox
                .next_with(owing, |id| self.fleet.registry.get(id))
            else {
                return Err("the fixture did not lend the clear command".into());
            };
            super::command::take_command(&mut hand, &mut self.body, &self.state, &self.fleet)
                .map_err(|why| why.to_string())?
        };
        match decision {
            Some(super::command::Decision::Clear { fresh, generation }) => {
                self.apply_clear(fresh, generation)
            }
            _ => Err("the fixture's clear command did not commit".into()),
        }
    }

    /// Drive a synthetic prompt not originating in the mailbox.
    pub(crate) fn deliberate_with_prompt(
        &mut self,
        exchange: &Scope,
        prompt: Prompt,
    ) -> Result<Outcome, Fault> {
        let Prompt {
            text,
            voice,
            preface,
        } = prompt;
        if let Err(refused) = self.body.log.append_user(text, None, voice, preface) {
            self.body.reply = None;
            self.abort_unready()?;
            return Err(refused.into());
        }
        self.deliberate(exchange)
    }

    /// Admit and commit a queued exchange's prompt without deliberating.
    pub(crate) fn take_exchange(&mut self) -> Option<Lease> {
        let owing = self.owing();
        let Next::Take { mut hand, exchange } = self
            .mailbox
            .next_with(owing, |id| self.fleet.registry.get(id))
        else {
            return None;
        };
        super::attend::take_input(&mut hand, &mut self.body, &self.state)
            .expect("fixture take-up records")
            .then_some(exchange)
    }
}

/// Open a job for a single queued input without preparing transcript records.
pub(crate) fn take_job(mailbox: &mut AgentMailbox, owing: bool) -> Option<(Input, Lease)> {
    take_single(mailbox, owing, Then::Job)
}

/// Take a single queued input without opening a job or entering the context.
pub(crate) fn take_input_without_job(mailbox: &mut AgentMailbox, owing: bool) -> Option<Input> {
    take_single(mailbox, owing, Then::Nothing).map(|(input, _)| input)
}

fn take_single(mailbox: &mut AgentMailbox, owing: bool, then: Then) -> Option<(Input, Lease)> {
    let Next::Take { mut hand, exchange } = mailbox.next_with(owing, |_| None) else {
        return None;
    };
    let (_, unit) = hand.take(then, vec![]).expect("fixture take-up records")?;
    Some((single_input(unit), exchange))
}

pub(crate) fn single_input(unit: Unit) -> Input {
    let Unit::Input(NonEmpty {
        first: (_, input),
        rest,
    }) = unit
    else {
        panic!("expected an input");
    };
    assert!(rest.is_empty(), "expected a single input, not a human run");
    input
}

/// Take the one queued input of `mailbox` without opening a job, and assert
/// nothing else is queued.
pub(crate) fn drain_one(mailbox: &mut AgentMailbox) -> Input {
    let mut hand = mailbox.drain();
    let (_, unit) = hand
        .take(Then::Nothing, vec![])
        .expect("fixture take-up records")
        .expect("one queued input");
    assert!(hand.front().is_none(), "expected no further items");
    single_input(unit)
}

/// Take up the parent's opening task without opening a job.
pub(crate) fn take_task(mailbox: &mut AgentMailbox) {
    let mut hand = mailbox.drain();
    let (_, unit) = hand
        .take(Then::Nothing, vec![])
        .expect("fixture task records")
        .expect("a queued task");
    assert!(matches!(single_input(unit), Input::Task(_)));
    assert!(hand.front().is_none());
}

/// Launch a child and put its joined thread in the parent's nursery.
pub(crate) fn launch_child(
    parent: &mut Agent,
    child: Agent,
    first: Option<String>,
) -> AgentAddress {
    assert!(
        child
            .address()
            .parent()
            .is_some_and(|address| address.id() == parent.id()),
        "a child is launched by its own parent"
    );
    let address = child.address().clone();
    if let Some(text) = first {
        address.steer(text, None).expect("test input posts");
    }
    let thread = super::spawn::attend_test(child).expect("test child launches");
    parent.body.nursery.adopt(address.clone(), thread);
    address
}

// ── worker registry: `/clear` cascade ─────────────────────────────────

/// Named apart from `shell_eval/builtins.rs`'s `test-block-forever`, since one
/// test binary installs both.
pub(crate) fn builtin_test_clear_block_forever(
    _args: &[Value],
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    loop {
        shell.poll()?;
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

pub(crate) fn scheme_test_clear_block_forever(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

static WORKER_REGISTRY_TEST_BUILTINS_ARR: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("test-clear-block-forever"),
    scheme_test_clear_block_forever,
    "test-only: block until cancelled.",
    BuiltinBody::Static(builtin_test_clear_block_forever),
)];
pub(crate) static WORKER_REGISTRY_TEST_BUILTINS: &[BuiltinEntry] =
    &WORKER_REGISTRY_TEST_BUILTINS_ARR;

/// A captured builtin `name` that ignores cancellation until released, and
/// records that it has been entered.
#[derive(Clone)]
pub(crate) struct HeldWorker {
    entered: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
    builtins: Arc<[BuiltinEntry]>,
}

impl HeldWorker {
    pub(crate) fn new(name: &'static str) -> Self {
        let entered = Arc::new(AtomicBool::new(false));
        let released = Arc::new(AtomicBool::new(false));
        let (seen, ready) = (entered.clone(), released.clone());
        let builtins: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
            Cow::Borrowed(name),
            scheme_test_clear_block_forever,
            "test-only: hold a worker until released.",
            BuiltinBody::Captured(Arc::new(move |_, _, shell| {
                seen.store(true, Ordering::Release);
                loop {
                    if ready.load(Ordering::Acquire) {
                        shell.poll()?;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            })),
        )]);
        Self {
            entered,
            released,
            builtins,
        }
    }

    pub(crate) fn builtins(&self) -> Arc<[BuiltinEntry]> {
        self.builtins.clone()
    }

    pub(crate) fn wait_entered(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.entered.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "the worker never entered its hold"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn release(&self) {
        self.released.store(true, Ordering::Release);
    }

    pub(crate) fn release_on_drop(&self) -> ReleaseOnDrop {
        ReleaseOnDrop(self.clone())
    }
}

/// Releases its worker on drop, so a failing test never leaves it holding
/// its thread; declare it after the session so the hold ends before teardown.
pub(crate) struct ReleaseOnDrop(HeldWorker);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// An actual service response, independent of local lifecycle failures.
pub(crate) fn service_response(status: u16, body: &str) -> crate::failure::ServiceFailure {
    use crate::failure::{GenaiFailure, ServiceCause, ServiceFailure, ServiceOperation};
    ServiceFailure {
        service: "test-service".into(),
        operation: ServiceOperation::Chat,
        context: vec![],
        cause: Box::new(ServiceCause::Genai(GenaiFailure::HttpError {
            status: u32::from(status),
            canonical_reason: reqwest::StatusCode::from_u16(status)
                .unwrap()
                .canonical_reason()
                .unwrap_or("")
                .into(),
            body: body.into(),
            headers: vec![],
        })),
    }
}
