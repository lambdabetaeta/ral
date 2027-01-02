//! Fixtures shared by two or more `mod tests` across the crate; a helper only
//! one of them needs belongs in that file instead.

use crate::agent::build::PreparedAgent;
use crate::agent::engine::failure;
use crate::agent::fleet::ChildThread;
use crate::agent::fleet::{Fleet, Launch};
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{
    Agent, FolderHost, LaunchConfig, LaunchEngine, Prompt, Rebind, RebindOutcome, TestLaunch,
};
use crate::card::{Card, Mark};
use crate::exarchate::Actor;
use crate::exarchate::UserAction;
use crate::exarchate::{
    AgentAddress, AgentLog, AgentMailbox, Declined, Exarchate, FollowUp, Lease, LiveStates,
    NameReservation, Next, OfferedItem, PostDetail, Vitals, all_commits,
};
use crate::failure::{AgentFailure, EngineStep};
use crate::host::Host;
use crate::provider::Toolset;
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Provider, ToolCall};
use crate::record::posting::{Posting, Said};
use crate::record::{
    AgentCommand, AgentId, BirthKind, Brief, Cause, Commit, Cursor, FolderChange, FolderOutcome,
    Forensic, Listening, Memory, Post, PostId, Proof, Record, Recorded, RecordedFolder, Sender,
    Started, Survivors, Transcript, Transient, Voice,
};
use crate::record::{Audience, Life, LocalControl, Proposal};
use ral_core::Runtime;
use ral_core::Shell;
use ral_core::Value;
use ral_core::authority::policy::GrantStack;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::Disconnect;
use ral_core::engine::EngineDefinition;
use ral_core::fact::{ConnectionClosed, ConnectionFailure};
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::CwdPath;
use ral_core::process::{Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::sync::LockExt;
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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
) -> Result<GrantStack, ral_core::error::Error> {
    let ceiling = crate::boot::boot_engine(session, shell)?;
    if let Some(dress) = DRESS.take() {
        dress(shell);
    }
    Ok(ceiling)
}

static DRESSED: EngineDefinition = EngineDefinition {
    tag: crate::shell_eval::builtins::ENGINE_TAG,
    runtime: dressed_runtime,
    boot: boot_dressed,
    named_profile: crate::policy::named_profile,
};

/// The engine definition for the next boot on this thread, with a customized runtime.
/// A `/clear` keeps the runtime so fitted, and boots a bare shell.
pub(crate) fn dressed(runtime: impl FnOnce(&mut Runtime) + 'static) -> &'static EngineDefinition {
    dressed_over(runtime, |_| {})
}

/// [`dressed`], also customizing the root shell after boot.
pub(crate) fn dressed_over(
    runtime: impl FnOnce(&mut Runtime) + 'static,
    shell: impl FnOnce(&mut Shell) + 'static,
) -> &'static EngineDefinition {
    RUNTIME_DRESS.set(Some(Box::new(runtime)));
    DRESS.set(Some(Box::new(shell)));
    &DRESSED
}

/// Fit the next shell booted on an already-dressed engine at home.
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
        definition: dressed_over(runtime, shell),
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

pub(crate) struct TestAgent {
    pub(crate) mailbox: AgentMailbox,
    fleet: Arc<Fleet>,
}

impl TestAgent {
    pub(crate) fn emitter(&self) -> crate::exarchate::Emitter {
        self.fleet.exarchate.emitter(self.id())
    }
}

impl std::ops::Deref for TestAgent {
    type Target = AgentAddress;

    fn deref(&self) -> &Self::Target {
        self.mailbox.address()
    }
}

/// A synthetic mailbox owner, without an engine or session log, using the
/// production names: a root, or a helper of `parent`.
pub(crate) fn test_agent(
    fleet: &Arc<Fleet>,
    name: &str,
    parent: Option<&AgentMailbox>,
) -> Result<TestAgent, AgentFailure> {
    let reserved = fleet.exarchate.name(name)?;
    let (id, called) = (reserved.id(), Arc::clone(reserved.as_arc()));
    let who = match parent {
        None => fleet.launch.root(id, called, fleet.exarchate.scope()),
        Some(parent) => fleet
            .launch
            .helper(parent.address().who(), id, called, false),
    };
    let started = Started {
        name: name.into(),
        selected: crate::provider::ModelSelection::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    };
    let rows = vec![
        Forensic::SystemNote {
            text: "synthetic fixture".into(),
        }
        .into(),
    ];
    let birth = |actor: &AgentMailbox, kind| {
        actor.birth(
            (reserved, who),
            started,
            kind,
            String::new(),
            rows,
            &SessionScope::default(),
        )
    };
    let (mailbox, commit) = if let Some(parent) = parent {
        let kind = BirthKind::Helper {
            task: "task".into(),
            memory: Memory::Amnemon,
        };
        birth(parent, kind)
    } else {
        let mut fixture = fleet
            .fixture
            .get()
            .expect("a synthetic fleet has a fixture actor")
            .lock_ignore_poison();
        let command = fixture
            .address()
            .act(UserAction::Command(AgentCommand::New {
                name: Some(name.into()),
            }))
            .expect("fixture hatch posts");
        let mut offered = fixture.drain().unwrap();
        assert!(matches!(offered.front(), Some(OfferedItem::Command(id, _)) if *id == command));
        let born = offered.take_by(|actor, command| birth(actor, BirthKind::New { command }));
        drop(offered);
        drop(fixture);
        born
    }
    .expect("a synthetic agent's head records")
    .expect("nothing stops a fixture birth");
    fleet
        .exarchate
        .certify(commit.number())
        .expect("fixture head certifies");
    fleet
        .exarchate
        .emitter(id)
        .attach()
        .expect("fixture attaches");
    Ok(TestAgent {
        mailbox,
        fleet: fleet.clone(),
    })
}

/// A synthetic helper of `parent`, its task still queued.
pub(crate) fn helper_of(fleet: &Arc<Fleet>, parent: &AgentMailbox, name: &str) -> TestAgent {
    test_agent(fleet, name, Some(parent)).expect("a fresh child of a live parent")
}

/// Where `exarchate`'s log stands.
pub(crate) fn here(exarchate: &Exarchate) -> Cursor {
    exarchate.live().look(|state| state.cursors.written)
}

/// Each record of `commits`, in order.
pub(crate) fn rows(commits: Vec<Commit>) -> Vec<Record> {
    (commits.into_iter())
        .flat_map(Commit::into_records)
        .map(Recorded::into_value)
        .collect()
}

/// Each record `exarchate` has written past `since`.
pub(crate) fn records_after(exarchate: &Exarchate, since: Cursor) -> Vec<Record> {
    rows(all_commits(exarchate, Some(since)))
}

/// The one commit of `exarchate` past `since`: one line, of one agent.
pub(crate) fn only_commit(exarchate: &Exarchate, since: Cursor) -> Commit {
    let commits = all_commits(exarchate, Some(since));
    <[Commit; 1]>::try_from(commits).map_or_else(
        |commits| panic!("one commit, not {commits:?}"),
        |[commit]| commit,
    )
}

/// The commits of `exarchate` past `since`, once `done` holds of them.
pub(crate) fn until_lines(
    exarchate: &Exarchate,
    since: Cursor,
    mut done: impl FnMut(&[Commit], &LiveStates) -> bool,
) -> Vec<Commit> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let found = exarchate.live().wait(Some(deadline), |state| {
        let commits = all_commits(exarchate, Some(since));
        done(&commits, &state.agents).then_some(commits)
    });
    found.expect("the exarchate gets there before the deadline")
}

/// The reason and failures `agent` died with.
pub(crate) fn until_died(exarchate: &Exarchate, agent: AgentId) -> (Cause, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let died = exarchate
        .live()
        .wait(Some(deadline), |state| state.agents.death(agent));
    died.expect("the agent dies")
}

/// As [`crate::exarchate::LiveStates::seen`].
pub(crate) fn seen(exarchate: &Exarchate, agent: AgentId) -> Option<(u64, Vitals)> {
    exarchate.live().look(|state| state.agents.seen(agent))
}

/// Pin a card under `key`.
pub(crate) fn pin(agent: &Agent, key: &str) -> Card {
    let card = Card(vec![Mark::heading(key)]);
    let pinned = LocalControl::Pinned {
        key: key.to_string(),
        card: Some(card.clone()),
    };
    agent.mailbox.control(pinned, Vec::new()).unwrap();
    card
}

/// The keys `agent` has pinned.
pub(crate) fn pins_of(agent: &AgentAddress) -> Vec<String> {
    agent
        .inspect(|view| view.pins().keys().cloned().collect())
        .unwrap()
}

pub(crate) fn pins(agent: &Agent) -> Vec<String> {
    pins_of(agent.address())
}

/// Settle the job that `mailbox` has open: whether it was stopped.
pub(crate) fn settle_next(mailbox: &mut AgentMailbox) -> bool {
    // The log takes no settlement that says otherwise.
    let stopping = mailbox.inspect(|view| matches!(view.mail().life(), Life::Stopping(_)));
    assert!(matches!(mailbox.next(), Next::Settled));
    stopping.unwrap()
}

pub(crate) fn unreplied(agent: &AgentAddress) -> bool {
    agent.inspect(|view| view.report().is_none()).unwrap()
}

// `View::owes` as a path is not general over the view's borrow.
#[allow(clippy::redundant_closure_for_method_calls)]
pub(crate) fn owes(agent: &AgentAddress) -> bool {
    agent.inspect(|view| view.owes()).unwrap()
}

#[allow(clippy::redundant_closure_for_method_calls)]
pub(crate) fn waits(agent: &AgentAddress) -> bool {
    agent.inspect(|view| view.waits()).unwrap()
}

#[allow(clippy::redundant_closure_for_method_calls)]
pub(crate) fn has_input(agent: &AgentAddress) -> bool {
    agent.inspect(|view| view.has_input()).unwrap()
}

/// A joined thread that has nothing left to do but tell `failures`.
pub(crate) fn torn_down(failures: &[&str]) -> ChildThread {
    let failures = failures.iter().map(ToString::to_string).collect();
    ChildThread::new(std::thread::spawn(|| failures))
}

/// How an engine whose transport was dropped is lost.
pub(crate) fn dropped() -> Disconnect {
    Disconnect::Lost(ConnectionFailure::Closed(
        ConnectionClosed::TransportDropped,
    ))
}

/// A provider whose every turn is one reply, each a ral word.
pub(crate) fn replying(replies: &[&str]) -> Arc<Provider> {
    let script = replies.iter().fold(Script::new(), |script, reply| {
        let source = format!("exarch-agents `reply {reply}");
        script.then(Reply::tool_calls(vec![ral_call("reply", &source)]))
    });
    scripted("test-model", script)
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
            "view-text {} $[1] $[5]",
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

/// Whether `message` is the one saying when the agent began.
pub(crate) fn is_began(message: &genai::chat::ChatMessage) -> bool {
    let text = message.content.first_text().unwrap_or_default();
    message.role == genai::chat::ChatRole::System && text.starts_with("This agent began at ")
}

/// Seed one closed exchange for context and transcript tests.
pub(crate) fn close_exchange(session: &mut Agent, prompt: &str, answer: &str) {
    let log = &mut session.body.log;
    log.append_user(prompt.to_string(), Voice::Human)
        .expect("a test prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(answer), None, None)
        .expect("a test answer");
}

/// Leave the supplied calls pending for a dispatch test.
pub(crate) fn open_tool_batch(session: &mut Agent, calls: Vec<ToolCall>) {
    let log = &mut session.body.log;
    log.append_user("run the tools".into(), Voice::Human)
        .expect("a test prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(calls), None, None)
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
        .address()
        .set_model_for_test(provider.selected().clone())
        .expect("a fixture's model change records");
    session.body.client = provider;
}

pub(crate) fn schedule(
    session: &Agent,
    trigger: &crate::schedule::Trigger,
    prompt: String,
    label: &str,
) {
    let origin = crate::record::ScheduleOrigin::Agent;
    book(&session.mailbox, trigger, prompt, label, origin).expect("a fixture's schedule");
}

/// Book `trigger` from now, as an enquiry would.
pub(crate) fn book(
    mailbox: &AgentMailbox,
    trigger: &crate::schedule::Trigger,
    prompt: String,
    label: &str,
    origin: crate::record::ScheduleOrigin,
) -> Result<(), crate::failure::ScheduleFailure> {
    let next = trigger.next_after(jiff::Timestamp::now());
    let schedule = crate::record::Schedule {
        prompt,
        trigger: trigger.describe(),
        cron: trigger.cron().cloned(),
        next_unix_ms: crate::schedule::unix_ms(next.expect("a fixture's next occurrence")),
        fires: 0,
        origin,
    };
    mailbox
        .schedule(label, schedule, Vec::new(), &SessionScope::default())
        .expect("a fixture's schedule records")
}

/// The labels booked.
pub(crate) fn schedules(session: &Agent) -> Vec<String> {
    session
        .address()
        .inspect(|view| {
            let bookings = view.schedules().iter();
            bookings.map(|(label, _)| label.to_owned()).collect()
        })
        .expect("a fixture's available exarchate")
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
    let host = Host::claim(root.fleet.clone());
    super::spawn::launch_test(root).expect("test host launches its root");
    host
}

/// Say that `agent` has ended, with a line of the log not certified, whose number is returned.
pub(crate) fn end_uncertified(agent: &Agent) -> u64 {
    let text = "a last line".into();
    agent.emitter().emit_or_end(Forensic::SystemNote { text });
    agent.emitter().transient(Transient::Died {
        reason: Cause::Ended,
        fault: None,
        failures: Vec::new(),
    });
    here(&agent.fleet.exarchate).commit
}

/// Attach another directly driven log to its fleet.
pub(crate) fn attach(agent: &Agent) {
    if agent.emitter().admit().is_err() {
        agent.emitter().attach().expect("test owner attaches");
    }
}

/// One shared folder, whose taking back reboots the root to fixed bounds.
struct TestFolderHost {
    grants: GrantStack,
    cwd: CwdPath,
    system: String,
    withdrawn: Option<Proof>,
    told: mpsc::Sender<RebindOutcome>,
}

impl FolderHost for TestFolderHost {
    fn brief(&self, outcome: Option<FolderOutcome>) -> Brief {
        let folder = RecordedFolder {
            name: "work".into(),
            folder: "/work".into(),
            read_only: false,
            withdrawn: self.withdrawn,
        };
        Brief {
            profile: None,
            brief: "one folder is shared".into(),
            folders: vec![folder],
            outcome,
        }
    }

    fn change(&mut self, change: &FolderChange, rebind: &mut Rebind<'_>) -> FolderOutcome {
        let &FolderChange::Withdraw { folder, survivors } = change else {
            return FolderOutcome::Refused("the test folder host only takes back".into());
        };
        let outcome = rebind(
            self.grants.clone(),
            self.cwd.clone(),
            self.system.clone(),
            survivors,
        );
        let ended = |why: String, unseen| FolderOutcome::Ended {
            why,
            unseen,
            adding: None,
        };
        let came = match &outcome {
            RebindOutcome::Rebound => {
                self.withdrawn = Some(Proof::Gone);
                FolderOutcome::Withdrawn(folder)
            }
            RebindOutcome::Busy { workers } => FolderOutcome::Busy {
                folder,
                by: workers.join(", "),
            },
            RebindOutcome::Failed(why) => FolderOutcome::Refused(why.clone()),
            RebindOutcome::LogRefused(why) => ended(why.clone(), None),
            RebindOutcome::Ended { teardown_failures } => ended(
                "teardown uncertified".into(),
                Some(teardown_failures.join("\n")),
            ),
        };
        // A child that awaits the log's line instead has dropped the receiver.
        let _ = self.told.send(outcome);
        came
    }
}

/// A test folder host and the receiver for its rebind outcomes.
pub(crate) fn test_folder_host(
    grants: GrantStack,
    cwd: CwdPath,
    system: &str,
) -> (
    Option<Mutex<Box<dyn FolderHost>>>,
    mpsc::Receiver<RebindOutcome>,
) {
    let (told, outcomes) = mpsc::channel();
    let folder_host = TestFolderHost {
        grants,
        cwd,
        system: system.into(),
        withdrawn: None,
        told,
    };
    (Some(Mutex::new(Box::new(folder_host))), outcomes)
}

/// [`test_folder_host`], rebinding to no grants where the test stands.
pub(crate) fn plain_folder_host() -> (
    Option<Mutex<Box<dyn FolderHost>>>,
    mpsc::Receiver<RebindOutcome>,
) {
    let cwd = ral_core::host::cwd().expect("a test cwd");
    test_folder_host(GrantStack::default(), cwd, "system after rebind")
}

/// Ask `root` to take the folder back.
pub(crate) fn withdraw(root: &AgentAddress, survivors: Survivors) -> Result<PostId, Declined> {
    let change = FolderChange::Withdraw {
        folder: 0,
        survivors,
    };
    root.act(UserAction::Command(AgentCommand::Folder(change)))
}

/// Proposes what it is given.
pub(crate) fn test_propose() -> crate::agent::Propose {
    Arc::new(|of, text, rationale, model| {
        Ok(Proposal {
            model,
            of,
            file: "config.ral".into(),
            was: String::new(),
            text,
            does: Vec::new(),
            rationale,
        })
    })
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
    use crate::enquiry::{AgentsRequest, Request, Start};
    use crate::record::Memory;
    use ral_core::data::FOValue;
    use ral_core::data::datum::Datum as _;
    use ral_core::error::Error;
    use ral_core::protocol::Run;
    use ral_core::shell::runtime::SurfaceSink;
    use ral_core::source::SourceOrigin;

    struct Capture<'a> {
        fleet: &'a Fleet,
        child: Option<(Engine, Memory)>,
    }

    impl ral_core::carrier::Host for Capture<'_> {
        fn listener(&self) -> SurfaceSink {
            std::sync::Arc::new(())
        }

        fn enquire(&mut self, req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
            let Ok(Request::Agents(AgentsRequest::Start(Start { spec, parent }))) =
                Request::decode(&req)
            else {
                panic!("a start request carries its marshalled parent")
            };
            let engine = self
                .fleet
                .launch
                .factory
                .make(
                    ral_core::protocol::Origin::Child(parent),
                    &SessionScope::default(),
                )
                .expect("the parent this run marshalled");
            self.child = Some((engine, spec.memory));
            Ok(FOValue::Unit)
        }
    }

    let reserved = parent
        .fleet
        .exarchate
        .name(name)
        .expect("a free child name");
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
        &SessionScope::default(),
    )
    .expect("parent engine dispatches marshalled child start");
    let (engine, memory) = host
        .child
        .unwrap_or_else(|| panic!("the run never marshalled a child: {report:?}"));
    drive_birth(parent, reserved, engine, helper(memory)).expect("a marshalled fixture is born")
}

fn helper(memory: Memory) -> BirthKind {
    BirthKind::Helper {
        task: "task".into(),
        memory,
    }
}

/// An unlaunched child of the human, born by taking a real open command.
pub(crate) fn human_child(
    session: &mut Agent,
    memory: Memory,
    requested: Option<String>,
) -> Result<Agent, String> {
    let fleet = session.fleet.clone();
    let name = requested
        .as_ref()
        .map_or_else(
            || Ok(fleet.exarchate.unnamed()),
            |name| fleet.exarchate.name(name),
        )
        .map_err(|why| format!("{why:?}"))?;
    let recipe = fleet.launch.recipe();
    let engine = fleet
        .launch
        .factory
        .make(
            recipe.fresh(RecordedGrants::default(), true),
            &SessionScope::default(),
        )
        .map_err(|why| failure(EngineStep::Starting, why).plain())?;
    let actor = session.address().clone();
    let open = match memory {
        Memory::Amnemon => AgentCommand::New { name: requested },
        Memory::Mnemon => AgentCommand::Branch { name: requested },
    };
    let post = actor
        .act(UserAction::Command(open))
        .map_err(|why| why.to_string())?;
    let mut offered = session.mailbox.drain().unwrap();
    assert!(matches!(offered.front(), Some(OfferedItem::Command(id, _)) if *id == post));
    let provider = session.body.client.clone();
    let owner = prepare_fixture(&fleet, name, engine, None, provider, false)?;
    offered
        .take_by(|actor, _| {
            let kind = match memory {
                Memory::Amnemon => BirthKind::New { command: post },
                Memory::Mnemon => BirthKind::Branch { command: post },
            };
            let context = session.body.log.context();
            bind_fixture(&fleet, (actor, context), owner, kind)
        })
        .map_err(|why| why.to_string())
}

fn prepare_fixture(
    fleet: &Arc<Fleet>,
    name: NameReservation,
    engine: super::engine::Engine,
    parent: Option<&AgentAddress>,
    provider: Arc<Provider>,
    listens: bool,
) -> Result<(NameReservation, PreparedAgent), String> {
    let grants = engine
        .read(&SessionScope::default(), |transport| {
            transport.recorded_grants()
        })
        .map_err(|why| why.to_string())?;
    let (id, called) = (name.id(), Arc::clone(name.as_arc()));
    let who = match parent {
        None => fleet.launch.root(id, called, fleet.exarchate.scope()),
        Some(parent) => fleet.launch.helper(parent.who(), id, called, listens),
    };
    let prepared = PreparedAgent::new(&fleet.launch, who, engine, provider, grants)
        .map_err(|why| why.plain())?;
    Ok((name, prepared))
}

fn drive_birth(
    parent: &Agent,
    name: NameReservation,
    engine: super::engine::Engine,
    kind: BirthKind,
) -> Result<Agent, String> {
    let actor = &parent.mailbox;
    let child = prepare_fixture(
        &parent.fleet,
        name,
        engine,
        Some(actor.address()),
        parent.body.client.clone(),
        matches!(kind, BirthKind::Listener(_)),
    )?;
    let context = parent.body.log.context();
    bind_fixture(&parent.fleet, (actor, context), child, kind).map_err(|why| why.to_string())
}

fn bind_fixture(
    fleet: &Arc<Fleet>,
    (actor, context): (&AgentMailbox, &crate::record::context::Context),
    (name, prepared): (NameReservation, PreparedAgent),
    kind: BirthKind,
) -> Result<Agent, crate::record::Unavailable> {
    let rows = vec![
        Forensic::SystemNote {
            text: "test fixture birth".into(),
        }
        .into(),
    ];
    let memory = kind.memory();
    let (mailbox, commit) = actor
        .birth(
            (name, Arc::clone(&prepared.who)),
            prepared.started.clone(),
            kind,
            prepared.system.clone(),
            rows,
            &SessionScope::default(),
        )?
        .expect("nothing stops a fixture birth");
    let log = AgentLog::born(
        mailbox.emitter(),
        fleet.launch.dir(),
        &prepared.started,
        &commit,
        (memory == Memory::Mnemon).then_some(context),
    );
    let pending = prepared.into_owner(fleet.clone(), mailbox, log);
    let (mut owner, engine) = pending.unlaunched();
    fleet.exarchate.certify(commit.number())?;
    attach(&owner);
    engine.install(owner.address(), 0, &owner.fleet);
    owner.state = super::EngineState::Live { engine };
    Ok(owner)
}

impl Agent {
    pub(crate) fn for_test(system: &str) -> io::Result<Self> {
        Self::for_test_with(TestLaunch::try_new(system)?)
    }

    pub(crate) fn for_test_with(cfg: TestLaunch) -> io::Result<Self> {
        Self::for_test_configured(cfg, |_| {})
    }

    pub(crate) fn for_test_configured(
        cfg: TestLaunch,
        configure: impl FnOnce(&mut Launch),
    ) -> io::Result<Self> {
        Self::launched_for_test(cfg, None, configure).map(|(agent, _)| agent)
    }

    pub(crate) fn born_for_test(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
    ) -> io::Result<Self> {
        let (fleet, engine) = Fleet::prepare(cfg, system, engine, RecordedGrants::default())?;
        fleet.start(engine, provider)?.drive_start()
    }

    #[cfg(unix)]
    pub(crate) fn socket_for_test(
        cfg: TestLaunch,
        factory: Arc<dyn super::Factory>,
    ) -> (Self, Arc<crate::app::Scratch>) {
        Self::launched_for_test(cfg, Some(factory), |_| {}).expect("a socket test owner")
    }

    /// Launched over `factory`, else at home.
    fn launched_for_test(
        cfg: TestLaunch,
        factory: Option<Arc<dyn super::Factory>>,
        configure: impl FnOnce(&mut Launch),
    ) -> io::Result<(Self, Arc<crate::app::Scratch>)> {
        use crate::agent::factory::LocalFactory;
        use ral_core::io::terminal::TerminalState;
        use ral_core::path::EnginePath;
        use ral_core::protocol::FreshSession;
        let TestLaunch {
            policy,
            system,
            grants,
            definition,
            scratch,
        } = cfg;
        let cwd = ral_core::host::cwd().expect("a test cwd");
        let session = FreshSession {
            env: scratch.env().clone(),
            ceiling: grants,
            ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
        };
        let factory = match factory {
            Some(factory) => factory,
            None => Arc::new(
                LocalFactory::new(definition, TerminalState::default(), scratch.clone())
                    .map_err(io::Error::other)?,
            ),
        };
        let engine = LaunchEngine { factory, session };
        let (mut fleet, engine) =
            Fleet::prepare(policy, system, engine, RecordedGrants::default())?;
        configure(&mut fleet.launch);
        let agent = fleet
            .start(engine, scripted("test-model", Script::new()))?
            .drive_start()?;
        Ok((agent, scratch))
    }

    pub(crate) fn seed(&self, text: String) {
        self.address()
            .stage_for_test(crate::record::SeedKind::Prompt, text)
            .expect("test seed stages");
    }

    pub(crate) fn fresh_child(&self) -> Result<Self, String> {
        let name = self.fleet.exarchate.unnamed();
        self.fresh_named(name, helper(Memory::Amnemon))
    }

    pub(crate) fn fresh_child_named(&self, name: &str) -> Result<Self, String> {
        let name = self
            .fleet
            .exarchate
            .name(name)
            .map_err(|why| format!("{why:?}"))?;
        self.fresh_named(name, helper(Memory::Amnemon))
    }

    /// An unlaunched child born to hear `on`, on a fresh shell.
    pub(crate) fn listening_child(&self, name: &str, on: Listening) -> Result<Self, String> {
        let name = (self.fleet.exarchate.name(name)).map_err(|why| format!("{why:?}"))?;
        self.fresh_named(name, BirthKind::Listener(Box::new(on)))
    }

    /// Hand this owner to a thread of its own.
    pub(crate) fn launch(self) {
        super::spawn::launch_test(self).expect("a test owner launches");
    }

    fn fresh_named(&self, name: NameReservation, kind: BirthKind) -> Result<Self, String> {
        let recipe = self.fleet.launch.recipe();
        let engine = self
            .fleet
            .launch
            .factory
            .make(
                recipe.fresh(RecordedGrants::default(), false),
                &SessionScope::default(),
            )
            .map_err(|why| failure(EngineStep::Starting, why).plain())?;
        drive_birth(self, name, engine, kind)
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        let command = AgentCommand::Clear;
        self.address()
            .act(UserAction::Command(command))
            .map_err(|why| why.to_string())?;
        let decision = {
            let Next::Command { mut offered, .. } = self.mailbox.next() else {
                return Err("the fixture did not offer the clear command".into());
            };
            super::command::take_front(
                &mut offered,
                &mut self.body,
                &self.state,
                &self.fleet,
                &SessionScope::default(),
            )
            .map_err(|why| why.to_string())?
        };
        match decision {
            Some(super::command::Decision::Clear { fresh, generation }) => {
                self.apply_clear(fresh, generation, &SessionScope::default())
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
        let Prompt { text, voice } = prompt;
        if let Err(refused) = self.body.log.append_user(text, voice) {
            self.abort_unready()?;
            return Err(refused.into());
        }
        self.deliberate(exchange)
    }

    /// Admit and commit a queued exchange's prompt without deliberating.
    pub(crate) fn take_exchange(&mut self) -> Option<Lease> {
        let Next::Take {
            mut offered,
            exchange,
        } = self.mailbox.next()
        else {
            return None;
        };
        super::main_loop::take_input(&mut offered, &mut self.body, &self.state)
            .expect("fixture take-up records")
            .then_some(exchange)
    }
}

/// Open a job for a single queued input without preparing transcript records.
pub(crate) fn take_job(mailbox: &mut AgentMailbox) -> Option<((Post, Option<PostDetail>), Lease)> {
    let Next::Take {
        mut offered,
        exchange,
    } = mailbox.next()
    else {
        return None;
    };
    let (_, unit) = offered
        .take(FollowUp::Job, vec![], None)
        .expect("fixture take-up records")?;
    Some((single_input(unit), exchange))
}

/// An offered input as its prompt reads it: the head's sender, the run's text, and
/// the extra.
pub(crate) fn input(unit: OfferedItem) -> (Post, Option<PostDetail>) {
    let OfferedItem::Input { posts, extra } = unit else {
        panic!("expected an input");
    };
    let crate::record::UserMessage { text, pictures } =
        crate::record::joined(posts.iter().map(|(_, post)| post));
    let sender = posts.first.1.sender;
    (
        Post {
            sender,
            text,
            pictures,
        },
        extra,
    )
}

/// [`input`], of a unit that is no human run.
pub(crate) fn single_input(unit: OfferedItem) -> (Post, Option<PostDetail>) {
    assert!(
        !matches!(&unit, OfferedItem::Input { posts, .. } if !posts.rest.is_empty()),
        "expected a single input, not a human run"
    );
    input(unit)
}

/// Take the one queued input of `mailbox` without opening a job, and assert
/// nothing else is queued.
pub(crate) fn drain_one(mailbox: &mut AgentMailbox) -> (Post, Option<PostDetail>) {
    let mut offered = mailbox.drain().unwrap();
    let (_, unit) = offered
        .take(FollowUp::Nothing, vec![], None)
        .expect("fixture take-up records")
        .expect("one queued input");
    assert!(offered.front().is_none(), "expected no further items");
    single_input(unit)
}

/// Take up the parent's opening task without opening a job.
pub(crate) fn take_task(mailbox: &mut AgentMailbox) {
    let mut offered = mailbox.drain().unwrap();
    let (_, unit) = offered
        .take(FollowUp::Nothing, vec![], None)
        .expect("fixture task records")
        .expect("a queued task");
    assert!(matches!(single_input(unit).0.sender, Sender::Agent { .. }));
    assert!(offered.front().is_none());
}

pub(crate) fn said(audience: Audience, text: String) -> Said {
    Said {
        audience,
        text,
        value: None,
    }
}

/// A private post by `from` that tags `to` and says `words`.
pub(crate) fn post(from: &Actor, to: &AgentAddress, words: &str) -> Posting {
    let text = format!("@{} {words}", to.name());
    from.post(said(Audience::Private, text), true)
        .expect("the post is made")
}

/// Join the one thread of `id` at the fleet: its failures.
pub(crate) fn join_one(fleet: &Fleet, id: AgentId) -> Vec<String> {
    fleet.join(|who| who.id == id)
}

/// Launch a child and give its joined thread to the fleet.
pub(crate) fn launch_child(parent: &Agent, child: Agent, first: Option<String>) -> AgentAddress {
    assert!(
        child
            .address()
            .parent()
            .is_some_and(|above| above.id == parent.id()),
        "a child is launched by its own parent"
    );
    let address = child.address().clone();
    if let Some(text) = first {
        address.say(&text).expect("test input posts");
    }
    let thread = super::spawn::attend_test(child).expect("test child launches");
    parent.fleet.launch.adopt(Arc::clone(address.who()), thread);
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
    crate::failure::ServiceFailure {
        message: format!("HTTP {status}: {body}"),
        status: Some(status),
        body: Some(body.into()),
    }
}

/// A model's answer in `text`, as the log has it.
pub(crate) fn answer_row(text: &str) -> Transcript {
    Transcript::AssistantMessage {
        turn: 1,
        message: genai::chat::ChatMessage::assistant(text.to_owned()),
        stop_reason: None,
        reply_author: None,
    }
}

/// Whether `record` logs an answer whose prose is `text`.
pub(crate) fn answers(record: &Record, text: &str) -> bool {
    matches!(record, Record::Transcript(Transcript::AssistantMessage { message, .. })
        if crate::record::prose(message).as_deref() == Some(text))
}

/// How `helper` last ended, its reply and all, which a report does not carry.
pub(crate) fn ended(
    exarchate: &crate::exarchate::Exarchate,
    helper: AgentId,
) -> crate::record::Status<ral_core::data::FOValue> {
    let state = exarchate.control(helper);
    let (_, status) = state.mail().status().expect("it has ended");
    status.clone()
}
