use super::{LATER, POST, ROOT, SEED};
use crate::agent::testkit::{self, ral_call};
use crate::agent::{Agent, LaunchConfig, LaunchEngine, TestLaunch};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::bus::UserAction;
use crate::crash::{self, AT, POWER_LOSS, Point, RELEASE, WAIT};
use crate::host::{Host, Launch, Stage};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Provider, ProviderSource, Toolset};
use crate::record::{
    Cause, Control, FolderOutcome, Forensic, Post, RECORD, Record, ScheduleOrigin, Sender, SideRow,
    Status, Survivors, recover,
};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::io::terminal::TerminalState;
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::XdgKind;
use ral_core::process::{CancelCause, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::shell::runtime::{Mooring, Settled};
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use ral_core::{Shell, Value};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{self, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ACTION: &str = "EXARCH_CRASH_CHILD";
const RUN: &str = "EXARCH_CRASH_RUN";
const DONE: u8 = 255;
const TERMINATED: u8 = 254;
const POLL: Duration = Duration::from_millis(5);
const RESUME_TIME: u64 = 1_900_000_000_000;
const SYSTEM: &str = "crash harness system";
const BATCH_PROMPT: &str = "run the three calls";

#[derive(Clone, Copy, Debug, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub(super) enum Action {
    Fresh,
    Post,
    RetrySource,
    Batch,
    DressedBatch,
    Term,
    Rest,
    Resume,
    Tree,
    Spawn,
    Clear,
    Withdraw,
    RootCut,
    Timer,
    Waking,
}

pub(super) struct Fixture {
    root: TestDir,
    runs: OwnDir,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let root = OwnDir::for_test("crash").unwrap();
        root.create_dir("work").unwrap();
        let runs = root
            .create_dir("state")
            .unwrap()
            .create_dir(EXARCH.name())
            .unwrap()
            .create_dir("project")
            .unwrap();
        Self { root, runs }
    }

    pub(super) fn make_run(&self, name: &str) -> OwnDir {
        self.runs.create_dir(name).unwrap()
    }

    pub(super) fn scratch_cache(&self) -> OwnDir {
        self.root
            .dir("cache")
            .unwrap()
            .dir(EXARCH.name())
            .unwrap()
            .dir("scratch")
            .unwrap()
    }
}

pub(super) struct Child {
    process: process::Child,
    stream: UnixStream,
    action: Action,
    point: Option<Point>,
}

impl Child {
    pub(super) fn start(
        fixture: &Fixture,
        run: &str,
        action: Action,
        point: Option<Point>,
        power_loss: bool,
    ) -> Self {
        let (stream, peer) = UnixStream::pair().unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream.set_write_timeout(Some(WAIT)).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "host::tests::crash::scripted_child",
                "--nocapture",
            ])
            .stdin(Stdio::from(OwnedFd::from(peer)))
            .current_dir(fixture.root.path().join("work"))
            .env("XDG_STATE_HOME", fixture.root.path().join("state"))
            .env("XDG_CACHE_HOME", fixture.root.path().join("cache"))
            .env("XDG_CONFIG_HOME", fixture.root.path().join("config"))
            .env("XDG_DATA_HOME", fixture.root.path().join("data"))
            .env(ACTION, action.as_ref())
            .env(RUN, run)
            .env(POWER_LOSS, if power_loss { "1" } else { "0" });
        if let Some(point) = point {
            command.env(AT, point.as_ref());
        } else {
            command.env_remove(AT);
        }
        let process = command.spawn().expect("spawn the exact crash fixture test");
        Self {
            process,
            stream,
            action,
            point,
        }
    }

    pub(super) fn reached(&mut self, point: Point) {
        self.receive(point as u8, point.as_ref());
    }

    pub(super) fn release(&mut self) {
        send(&mut self.stream, RELEASE);
    }

    pub(super) fn terminate_and_release(&mut self) {
        use rustix::process::{Pid, Signal, kill_process};
        let pid = Pid::from_raw(self.process.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).expect("deliver SIGTERM to the held exarch child");
        self.receive(TERMINATED, "the Host forwarder to set Terminated");
        self.release();
    }

    pub(super) fn kill(mut self) {
        self.process
            .kill()
            .expect("send SIGKILL to the child at its cut");
        assert_eq!(self.wait().signal(), Some(libc::SIGKILL));
    }

    pub(super) fn finish(mut self) {
        self.receive(DONE, "scripted child completion");
        let status = self.wait();
        assert!(
            status.success(),
            "{:?} at {:?} exited with {status}",
            self.action,
            self.point
        );
    }

    fn receive(&mut self, expected: u8, description: &str) {
        let mut received = [0];
        self.stream
            .read_exact(&mut received)
            .unwrap_or_else(|error| {
                panic!(
                    "{:?} at {:?}: awaiting {description}: {error}",
                    self.action, self.point
                )
            });
        assert_eq!(
            received,
            [expected],
            "{:?} at {:?}: awaiting {description}",
            self.action,
            self.point
        );
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self
                .process
                .try_wait()
                .expect("read crash fixture exit status")
            {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "{:?} at {:?} did not exit",
                self.action,
                self.point
            );
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !matches!(self.process.try_wait(), Ok(Some(_))) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

fn send(stream: &mut UnixStream, code: u8) {
    stream
        .write_all(&[code])
        .expect("write to crash control stream");
    stream.flush().expect("flush the crash control stream");
}

pub(super) fn scripted_child() {
    let Some(action) = ral_core::host::var(ACTION) else {
        return;
    };
    crash::validate();
    let action = action.parse().unwrap();
    let mut stream = crash::control().expect("the dedicated inherited socket");
    stream.set_write_timeout(Some(WAIT)).unwrap();
    let name = ral_core::host::var(RUN).unwrap();
    let run = EXARCH
        .own(XdgKind::State)
        .unwrap()
        .dir("project")
        .unwrap()
        .dir(&name)
        .unwrap();
    crate::boot::face_process_signals(&TerminalState::default());
    // Barred, a root takes no seed; set before any owner starts, the bar is
    // there first. It lasts until the child ends.
    let (host, _bar) = match action {
        Action::Rest | Action::Resume => held(resume(&run, matches!(action, Action::Resume))),
        Action::Post | Action::RetrySource => held(start(&run, action)),
        Action::DressedBatch => (dressed_batch(&run), None),
        Action::Tree => (tree(&run), None),
        Action::Timer => (timer(&run), None),
        Action::Waking => (waking(&run), None),
        _ => (released(start(&run, action)), None),
    };
    match action {
        Action::Post | Action::RetrySource => {
            // Withheld, nothing certifies the post.
            withhold_certification(&host);
            let text = if matches!(action, Action::RetrySource) {
                LATER
            } else {
                POST
            };
            host.fleet().log.address(ROOT).unwrap().say(text).unwrap();
        }
        Action::Batch | Action::DressedBatch | Action::Term | Action::Spawn => {
            if matches!(action, Action::Term) {
                let deadline = Instant::now() + WAIT;
                while host.fleet().log.scope().cause() != Some(CancelCause::Terminated) {
                    assert!(Instant::now() < deadline, "Host did not forward SIGTERM");
                    std::thread::sleep(POLL);
                }
                send(&mut stream, TERMINATED);
            } else {
                let _ = super::super::until_settled(&host, super::super::begun(&host));
            }
        }
        Action::Clear => {
            // The root takes the command only after its post is certified, so no
            // sync of the post can also certify the epoch.
            let bar = host.fleet().log.bar(ROOT);
            host.fleet()
                .log
                .address(ROOT)
                .unwrap()
                .act(UserAction::Command(
                    crate::agent_directory::Command::ContextRewrite(
                        crate::agent_directory::ContextRewrite::Clear,
                    ),
                ))
                .unwrap();
            drop(bar);
            await_control(&host, |control| matches!(control, Control::Cleared));
        }
        Action::Withdraw => {
            let bar = host.fleet().log.bar(ROOT);
            let root = host.fleet().log.address(ROOT).unwrap();
            testkit::withdraw(&root, Survivors::Stop).unwrap();
            drop(bar);
            await_control(&host, |control| {
                matches!(control, Control::Briefed(brief)
                    if brief.outcome == Some(FolderOutcome::Withdrawn(0)))
            });
        }
        Action::RootCut => {
            // The post stays pending.
            let _bar = host.fleet().log.bar(ROOT);
            host.fleet().log.address(ROOT).unwrap().say(POST).unwrap();
            host.fleet().log.exit_root(ROOT, Cause::Cancelled);
        }
        Action::Timer => await_control(&host, |control| {
            matches!(
                control,
                Control::Posted(Post {
                    sender: Sender::Wakeup { .. },
                    ..
                })
            )
        }),
        Action::Waking => await_control(&host, |_| false),
        Action::Fresh | Action::Rest | Action::Resume | Action::Tree => {}
    }
    assert_eq!(host.end(), Vec::<String>::new());
    send(&mut stream, DONE);
}

/// Park the first thread to sync, so that no line committed after this is
/// certified by anyone before the cut.
fn withhold_certification(host: &Host) {
    host.fleet().log.emitter(ROOT).before_sync(|| {
        loop {
            std::thread::park();
        }
    });
}

fn config(run: &OwnDir) -> LaunchConfig {
    LaunchConfig {
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(run)
    }
}

fn batch(second: &str) -> Arc<Provider> {
    testkit::scripted(
        "test-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("first", "to-string 'first-answer'"),
                ral_call("second", second),
                ral_call("third", "to-string 'third-answer'"),
            ]))
            .then(Reply::text("finished the batch")),
    )
}

/// One `start` call, so the birth is the real spawn's.
fn spawn() -> Arc<Provider> {
    testkit::scripted(
        "test-model",
        Script::new().then(Reply::tool_calls(vec![ral_call(
            "start",
            "exarch-agents `start [prompt: #'go'#, name: 'first', type: `amnemon, \
             grant: `inherit, model: `inherit]",
        )])),
    )
}

fn released(launch: Launch) -> Host {
    launch.activate().unwrap().0
}

fn held(launch: Launch) -> (Host, Option<impl Drop>) {
    let bar = launch.assembled.fleet().log.bar(ROOT);
    (released(launch), Some(bar))
}

fn start(run: &OwnDir, action: Action) -> Launch {
    let scratch = Scratch::start(EXARCH, run, RunLock::try_acquire(run).unwrap()).unwrap();
    let idle = || testkit::scripted("test-model", Script::new());
    let (provider, stage) = match action {
        Action::Batch | Action::Term => (
            batch("to-string 'second-answer'"),
            Some(Stage::Prompt(BATCH_PROMPT.into())),
        ),
        Action::RetrySource => (idle(), Some(Stage::Prompt(POST.into()))),
        Action::Spawn => (spawn(), Some(Stage::Prompt("start a helper".into()))),
        _ => (idle(), None),
    };
    let policy = match action {
        // The root's one `start` needs fuel.
        Action::Spawn => LaunchConfig {
            fuel: 1,
            ..config(run)
        },
        Action::Withdraw => LaunchConfig {
            folder_host: testkit::plain_folder_host().0,
            ..config(run)
        },
        _ => config(run),
    };
    Launch::starting(
        policy,
        SYSTEM.into(),
        LaunchEngine::for_test(Arc::new(scratch)),
        provider,
        RecordedGrants::default(),
        stage,
    )
    .unwrap()
}

fn resume(run: &OwnDir, seed: bool) -> Launch {
    let lock = RunLock::try_existing(run).unwrap();
    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), run).unwrap();
    let stage = Stage::Prompt(SEED.into());
    let options = recover::ResumeOptions {
        now: RESUME_TIME,
        headless: false,
        seed: seed.then(|| {
            let (kind, text) = stage.seed();
            (kind, text.into())
        }),
        resume_on_reset: false,
        shells: recover::OldShellStatus::Here,
    };
    let admitted = crate::runs::admit_resume(&mut tree, &options).unwrap();
    let scratch = Scratch::resumed(EXARCH, run, lock).unwrap();
    Launch::resumption(
        config(run),
        SYSTEM.into(),
        LaunchEngine::for_test(Arc::new(scratch)),
        Some(&testkit::scripted("test-model", Script::new())),
        tree,
        admitted,
        &options,
    )
    .unwrap()
}

const MARKER: &str = "crash-shell-entry";

fn dressed_owner(run: &OwnDir) -> Agent {
    let scratch = Scratch::start(EXARCH, run, RunLock::try_acquire(run).unwrap()).unwrap();
    Agent::for_test_with(TestLaunch {
        policy: LaunchConfig {
            provider_source: Arc::new(ProviderSource::scripted([Script::new()])),
            ..config(run)
        },
        system: SYSTEM.into(),
        grants: ral_core::authority::policy::GrantStack::default(),
        definition: testkit::dressed(|runtime| runtime.install_builtins(&MARKER_BUILTINS)),
        scratch: Arc::new(scratch),
    })
    .unwrap()
}

fn dressed_batch(run: &OwnDir) -> Host {
    let mut owner = dressed_owner(run);
    testkit::set_provider(&mut owner, batch(MARKER));
    owner.seed(BATCH_PROMPT.into());
    testkit::host(owner)
}

fn tree(run: &OwnDir) -> Host {
    let root = dressed_owner(run);
    let first = testkit::marshalled_child(&root, "first", "`inherit");
    first
        .mailbox
        .deliver_report(Status::Replied(ral_core::data::FOValue::Unit))
        .unwrap();
    let row = SideRow::Forensic(Forensic::SystemNote {
        text: "test decision".into(),
    });
    root.mailbox
        .message(first.address(), "a second task", |_| row.clone())
        .unwrap();
    first.mailbox.close(Cause::Ended, None).unwrap();
    drop(first);
    let second = testkit::marshalled_child(&root, "second", "`inherit");
    assert!(root.mailbox.dismiss(second.address(), |_| row).unwrap());
    drop(second);
    testkit::host(root)
}

fn timer(run: &OwnDir) -> Host {
    let mut owner = dressed_owner(run);
    owner
        .body
        .schedules
        .schedule(
            (&owner.mailbox, &SessionScope::default()),
            crate::schedule::Trigger::After(Duration::from_millis(20)),
            "from the timer".into(),
            "alarm".into(),
            ScheduleOrigin::Agent,
            Vec::new(),
        )
        .unwrap();
    // The child dies barred, so that nothing follows the fire.
    std::mem::forget(owner.address().run().bar(owner.id()));
    testkit::host(owner)
}

/// Events are heard for a booking that listens, and an agent is born on them.
fn waking(run: &OwnDir) -> Host {
    let owner = dressed_owner(run);
    let watch = crate::record::tests::listening_schedule("c0", 0);
    let booking = owner
        .mailbox
        .schedule("watch", watch, Vec::new(), &SessionScope::default())
        .unwrap();
    owner.emitter().certify().unwrap();
    let found = Ok(serde_json::from_str(r#"{"events":[1],"cursor":"c1"}"#).unwrap());
    owner.address().hear(
        "watch",
        crate::bus::Heard {
            booking,
            fires: 0,
            found,
        },
    );
    testkit::host(owner)
}

fn await_control(host: &Host, wanted: impl Fn(&Control) -> bool) {
    let found = |record: &_| matches!(record, Record::Control(control) if wanted(control));
    let since = super::super::begun(host);
    let _ = testkit::until_lines(&host.fleet().log, since, |commits, _| {
        (commits.iter())
            .filter(|commit| commit.agent() == ROOT)
            .any(|commit| commit.values().into_iter().any(found))
    });
}

static MARKER_BUILTINS: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed(MARKER),
    marker_scheme,
    "Pause after the second captured call really entered the shell.",
    BuiltinBody::Static(mark_shell_entry),
)];

fn marker_scheme(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

#[allow(clippy::unnecessary_wraps, reason = "fixed builtin signature")]
fn mark_shell_entry(_: &[Value], _: &Mooring, _: &mut Shell) -> Settled<Value> {
    crash::hit(Point::BatchCall2Started);
    Ok(Value::UNIT)
}
