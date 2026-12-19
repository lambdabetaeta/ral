//! Fixtures shared by two or more `mod tests` across the crate; a helper only
//! one of them needs belongs in that file instead.

use crate::agent::build::Parent;
use crate::agent::fleet::{Fleet, Name, Unborn};
use crate::agent::handle::Shared;
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Admission, Agent, AgentHandle, Prompt, TestLaunch};
use crate::bus::{AgentMailbox, Emitter, Input, Lease, Next, Rest, Then, Unit};
use crate::host::Host;
use crate::provider::Toolset;
use crate::provider::scripted::Script;
use crate::provider::{Provider, ToolCall};
use crate::record::{Born, Control, NonEmpty, Voice};
use ral_core::Runtime;
use ral_core::Shell;
use ral_core::Value;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::engine::EngineDefinition;
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::{Scope, ScopeNode};
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    pub(crate) parent: Option<AgentHandle>,
    pub(crate) returns: bool,
    pub(crate) admission: Admission,
    pub(crate) home: Option<ScopeNode>,
    pub(crate) elapsed: Duration,
    pub(crate) fuel: u32,
    pub(crate) search: bool,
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
            search: false,
        }
    }

    pub(crate) fn child(name: &str, parent: &AgentHandle, home: ScopeNode) -> Self {
        Self {
            parent: Some(parent.clone()),
            returns: true,
            admission: Admission::Parent {
                idle: crate::agent::fleet::HELPER_IDLE,
            },
            home: Some(home),
            fuel: parent.0.fuel.saturating_sub(1),
            search: parent.0.search,
            ..Self::new(name)
        }
    }
}

/// The mailbox ends the home before the name is released.
pub(crate) struct TestAgent {
    handle: AgentHandle,
    pub(crate) mailbox: AgentMailbox,
    _name: Name,
}

impl std::ops::Deref for TestAgent {
    type Target = AgentHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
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
        search,
    } = spec;
    let reserved = fleet.registry.name(&name)?;
    let id = crate::agent::fresh_id();
    let started = Instant::now()
        .checked_sub(elapsed)
        .expect("test birth fits the clock");
    let home = home.unwrap_or_else(|| fleet.registry.root.child());
    let recorder = crate::record::Emitter::none();
    recorder.bind(home.clone());
    let (folds, _) = recorder
        .begin(
            crate::record::Started {
                session_id: id,
                name: name.clone(),
                parent: parent.as_ref().map(AgentHandle::id),
                returns,
                selected: crate::provider::Selected::for_test("test-model"),
                log_dir: fleet.launch.run_dir().path().to_path_buf(),
                at_unix_ms: 0,
                grants: ral_core::protocol::RecordedGrants::default(),
            },
            vec![],
            vec![],
        )
        .expect("a synthetic agent's head");
    let mailbox = AgentMailbox::new(
        id,
        home,
        recorder,
        Arc::clone(&fleet.barrier),
        admission,
        parent.as_ref().map(|parent| parent.0.address.clone()),
        folds,
    );
    let handle = AgentHandle(Arc::new(Shared {
        id,
        name,
        log_dir: fleet.launch.run_dir().clone(),
        run_dir: fleet.launch.run_dir().clone(),
        started,
        parent,
        fuel,
        search,
        address: mailbox.address(),
    }));
    fleet.registry.bind(&reserved, &handle);
    Ok(TestAgent {
        handle,
        mailbox,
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
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    // Discarded, so a block- or handle-valued binding still settles on data.
    let text = session
        .ral(
            &session.mailbox.home().child(),
            &format!("let _ = ${name}"),
            5,
            &emit,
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
    let (emit, _rx) = crate::bus::dummy_emitter();
    let viewed = session.ral(
        &ral_core::process::SessionScope::default().child(),
        &format!(
            "view-text {} 1 5",
            ral_core::syntax::quote_word(&ral_core::path::shown(path))
        ),
        5,
        &emit,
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
    let body = &mut *session.body;
    session
        .mailbox
        .transact(|txn| {
            body.schedules.schedule(
                txn,
                trigger,
                prompt,
                label,
                crate::record::ScheduleOrigin::Agent,
                Vec::new(),
            )
        })
        .expect("the fixture mailbox is intact")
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
    Agent::for_test_with(TestLaunch {
        returns,
        ..TestLaunch::new("system")
    })
    .expect("test trunk")
}

pub(crate) fn host(root: Agent) -> Host {
    Host::adopt(vec![(root, None)]).expect("test host launches its root")
}

/// The toolless, conversing `--chat` root.
pub(crate) fn chat_trunk() -> Agent {
    Agent::for_test_with(TestLaunch {
        returns: false,
        tools: Toolset::default(),
        ..TestLaunch::new("system")
    })
    .expect("chat test trunk")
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

    struct Capture {
        fleet: Arc<Fleet>,
        child: std::sync::Mutex<Option<(Engine, Memory)>>,
    }

    impl ral_core::carrier::Host for Capture {
        fn surface(&self, _val: &FOValue) {}

        fn enquire(&self, req: FOValue) -> Result<FOValue, Error> {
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
            *self.child.lock().unwrap() = Some((engine, spec.memory));
            Ok(FOValue::Unit)
        }
    }

    let reserved = parent.fleet.registry.name(name).expect("a free child name");
    let host = Arc::new(Capture {
        fleet: Arc::clone(&parent.fleet),
        child: std::sync::Mutex::default(),
    });
    let script = format!(
        "exarch-agents `start [prompt: #'go'#, name: '{name}', type: `amnemon, \
         grant: {grant}, model: `inherit]"
    );
    let report = ral_core::carrier::dispatch_to_report(
        parent.engine().transport(),
        Run::captured(script.as_str(), SourceOrigin::named("<test>")),
        host.clone(),
        None,
    )
    .expect("parent engine dispatches marshalled child start");
    let (engine, memory) = host
        .child
        .lock()
        .unwrap()
        .take()
        .unwrap_or_else(|| panic!("the run never marshalled a child: {report:?}"));
    Agent::born(
        &parent.fleet,
        Parent::Agent(&parent.handle, parent.mailbox.home().child()),
        reserved,
        engine,
        &parent.fleet.launch.recipe().template,
        parent.body.client.clone(),
        (memory == Memory::Mnemon).then(|| parent.body.log.inherited_context()),
    )
    .expect("a marshalled child is born")
}

/// An unlaunched child of the human, with a fresh engine.
pub(crate) fn human_child(
    session: &Agent,
    memory: crate::record::Memory,
    name: Option<String>,
) -> Result<Agent, String> {
    let registry = &session.fleet.registry;
    let name = name
        .map_or_else(|| Ok(registry.unnamed()), |name| registry.name(&name))
        .map_err(|error| error.to_string())?;
    let recipe = session.fleet.launch.recipe();
    let engine = session
        .fleet
        .launch
        .location
        .make(ral_core::protocol::Origin::Fresh(
            ral_core::protocol::FreshSession {
                console: true,
                ..recipe.engine
            },
        ))
        .map_err(|unbooted| ral_core::error::Error::from(unbooted).to_string())?;
    Agent::born(
        &session.fleet,
        Parent::Human,
        name,
        engine,
        &recipe.template,
        session.body.client.clone(),
        (memory == crate::record::Memory::Mnemon).then(|| session.body.log.inherited_context()),
    )
    .map_err(|error| error.to_string())
}

impl Agent {
    /// Drive a synthetic prompt not originating in the mailbox.
    pub(crate) fn deliberate_with_prompt(
        &mut self,
        exchange: &Scope,
        prompt: Prompt,
        emit: &Emitter,
    ) -> Result<Outcome, Fault> {
        self.couple(emit);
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
        self.deliberate(exchange, emit)
    }

    /// Admit and commit a queued exchange's prompt without deliberating.
    pub(crate) fn take_exchange(&mut self) -> Option<Lease> {
        let rest = self.rest();
        let Next::Take { mut hand, exchange } = self.mailbox.next(rest) else {
            return None;
        };
        super::attend::take_input(&mut hand, &mut self.body, &self.state)
            .expect("fixture take-up records")
            .then_some(exchange)
    }
}

/// Open a job for a single queued input without preparing transcript records.
pub(crate) fn take_job(mailbox: &mut AgentMailbox, rest: Rest) -> Option<(Input, Lease)> {
    take_single(mailbox, rest, Then::Job)
}

/// Take a single queued input without opening a job or entering the context.
pub(crate) fn take_input_without_job(mailbox: &mut AgentMailbox, rest: Rest) -> Option<Input> {
    take_single(mailbox, rest, Then::Nothing).map(|(input, _)| input)
}

fn take_single(mailbox: &mut AgentMailbox, rest: Rest, then: Then) -> Option<(Input, Lease)> {
    let Next::Take { mut hand, exchange } = mailbox.next(rest) else {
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
pub(crate) fn take_task(handle: &AgentHandle, mailbox: &mut AgentMailbox) {
    let parent = handle
        .parent()
        .expect("a task's sender is the agent's parent");
    handle
        .0
        .address
        .post(Input::Task(crate::bus::AgentMessage {
            from: parent.id(),
            from_name: parent.0.name.clone(),
            text: "task".into(),
        }))
        .unwrap();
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
    emit: &Emitter,
) -> AgentHandle {
    assert!(
        child
            .handle
            .parent()
            .is_some_and(|handle| handle.id() == parent.id()),
        "a child is launched by its own parent"
    );
    let handle = child.handle();
    let born = Born {
        log_dir: child.log_dir().clone(),
        name: handle.0.name.clone(),
        parent: Some(parent.id()),
        resumed: None,
        reader: child.recorder().reader(),
    };
    let first = first.map(|text| {
        crate::bus::Input::Task(crate::bus::AgentMessage {
            from: parent.id(),
            from_name: parent.handle.0.name.clone(),
            text,
        })
    });
    let thread = child.launch(born, first, emit).unwrap_or_else(|error| {
        parent.body.failures.extend(error.failures);
        panic!(
            "could not launch test child {}: {}",
            handle.id(),
            error.cause
        )
    });
    parent.body.nursery.adopt(handle.clone(), thread);
    handle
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
