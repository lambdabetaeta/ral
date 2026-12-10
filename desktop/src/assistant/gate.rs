//! The gated job loop and the ordered ingress (L7): each settled job is walked and certified
//! before the next is released, and an order heading the window's queue (a folder change or
//! a rewind) waits for that and for the messages ahead of it; a change, also for a hold on
//! the fleet. A posted rewind holds the queue until the root answers it.

use crate::assistant::prompt;
use crate::product::Shared;
use crate::wire::{FolderChange, FolderOutcome, JobId, RequestId, TenureDto};
use exarch::host::{Gate, Hold};
use exarch::port::{BusReceiver, Signal, Sink};
use exarch::record::{AgentId, Control, Forensic, PostId, Record, Transcript, Transient, Voice};
use ral_core::carrier::Severed;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(100);

/// The conversation, as the loop drives it.
pub(crate) trait Seat {
    fn root(&self) -> AgentId;
    fn feed(&self) -> &BusReceiver;
    /// The window's sentence for a lost engine.
    fn engine_lost(&self, cause: &Severed) -> String;
    /// Admit the next job.
    fn release(&self) -> Result<(), String>;
    /// Withdraw an unused release; `None` once the root has ended.
    fn revoke(&self) -> Option<Gate>;
    /// Whether human messages wait in the root's mailbox, or it has ended: either way, release.
    fn waiting(&self) -> bool;
    fn hold(&self) -> Option<Hold>;
    /// Walk every shared writable folder after a settled job.
    fn settled(&mut self);
    /// A human's change, judged and prepared before any of it is exposed.
    type Ready;
    /// Needs no hold: nothing it touches is shared yet.
    fn ready(&mut self, change: &FolderChange) -> Self::Ready;
    /// A workspace folder's path string for the assistant prompt.
    fn folder_path(&self, name: &vm_manager::FolderName, share: &vm_manager::Share) -> String;
    /// Whether a change restarted the shell since last asked.
    fn take_shell_restarted(&mut self) -> bool;
    /// Make a prepared change while no agent takes up an item.
    fn change(&mut self, ready: Self::Ready, held: &mut Hold) -> FolderOutcome;
    /// Every tenure, with its account.
    fn folders(&self) -> Vec<TenureDto>;
    /// What the agent should know is shared.
    fn shared(&self) -> Shared;
    /// The conversation is ending: no account of a shared folder stands as current, and `why`
    /// says so.
    fn invalidate(&mut self, why: &str);
}

/// The window, as the loop publishes to it.
pub(crate) trait Stage {
    /// Whether this conversation still owns the window.
    fn current(&self) -> bool;
    fn failure(&self, message: String);
    /// Publishes `folders` alone.
    fn folders(&self, folders: Vec<TenureDto>);
    /// False once the window has moved on.
    fn job_began(&self, job: JobId) -> bool;
    /// Publishes `folders`, which carry the job's accounts, then the job's end.
    fn job_done(&self, job: JobId, stopped: bool, folders: Vec<TenureDto>);
    /// The order heading the window's queue, if one does.
    fn order(&self) -> Option<Order>;
    /// Publishes `folders` and the outcome, retires the change, then submits the messages
    /// behind it up to the next order, the first carrying `preface`.
    fn changed(
        &self,
        request: RequestId,
        outcome: FolderOutcome,
        folders: Vec<TenureDto>,
        preface: Option<String>,
    ) -> Result<(), String>;
    /// Posts the rewind heading the queue, which stays there until answered; `None` once the
    /// window has moved on.
    fn rewind(&self) -> Result<Option<PostId>, String>;
    /// Retires the rewind heading the queue, made; the next message carries `preface`.
    fn rewound(&self, preface: Option<String>);
    /// Retires the rewind heading the queue, refused.
    fn unrewound(&self);
    /// The agent has taken up a prefaced message.
    fn heard(&self);
    /// The agent changed its model.
    fn model_changed(&self, selected: exarch::provider::Selected);
}

/// What the window's queue asks of the conversation in its turn, behind the messages before it.
#[derive(Clone, Debug)]
pub(crate) enum Order {
    Change(RequestId, FolderChange),
    /// Withdraw this turn and every later one from the agent's context.
    Rewind(u64),
}

/// The root's release, as the loop has seen it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Release {
    /// None given since the last certified settlement: no job can open.
    Shut,
    /// Given, and not yet seen taken.
    Open,
    /// Taken by a job, whose certified settlement shuts it.
    Taken,
}

/// A rewind posted to the root and not yet answered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rewinding {
    Posted(PostId),
    /// The root's next `Rewound` makes it; its next error refuses it.
    Taken,
}

/// The workspace shell, as the agent knows it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shell {
    Original,
    /// Restarted, and every preface tells so until one is read.
    Restarted,
    /// Restarted, and the agent read so; a rewind may cut that.
    Told,
}

/// The newest preface, as the agent has read it: what it was `told`, and a restart it is owed
/// word of, advance only once it is `Read` and the job that read it is certified.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Note {
    Unheard,
    Heard,
    Read,
}

/// What the agent is told is shared before its first message.
const UNTOLD: Shared = Shared::new();

/// The preface owed to the agent's first message, which `run` then tends.
pub(crate) fn opening(seat: &impl Seat) -> Option<String> {
    preface(seat, Some(&UNTOLD), Shell::Original)
}

/// What to tell the agent of the shared folders, given what it was `told`.
fn preface(seat: &impl Seat, told: Option<&Shared>, shell: Shell) -> Option<String> {
    prompt::preface(
        told,
        &seat.shared(),
        |name, share| seat.folder_path(name, share),
        shell == Shell::Restarted,
    )
}

/// The cut may take any preface the agent read, the opening one included, so the whole map is
/// told afresh, and any restart again.
fn rewound(seat: &impl Seat, stage: &impl Stage, told: &mut Option<Shared>, shell: &mut Shell) {
    *told = None;
    if *shell == Shell::Told {
        *shell = Shell::Restarted;
    }
    stage.rewound(preface(seat, None, *shell));
}

/// Why an account was voided when the conversation ended as it was meant to end.
pub(crate) const ENDED: &str = "the conversation ended";

/// Invalidates the accounts for `why` and publishes them, so none shown stands as current.
pub(crate) fn void(seat: &mut impl Seat, stage: &impl Stage, why: &str) {
    seat.invalidate(why);
    stage.folders(seat.folders());
}

/// Release the first job, then walk and release after each settlement, making each order in
/// its turn, until the conversation ends. `Err(explained)` says whether a failure
/// was already shown.
pub(crate) fn run<S: Seat>(
    seat: &mut S,
    stage: &impl Stage,
    sink: &mut impl Sink,
) -> Result<(), bool> {
    let root = seat.root();
    let mut synced = 0;
    let mut pending = None;
    let mut release = Release::Shut;
    let mut told = Some(UNTOLD);
    let mut shell = Shell::Original;
    let mut note = Note::Unheard;
    let mut ready = None;
    let mut rewinding = None;
    loop {
        if pending.is_none()
            && rewinding.is_none()
            && let Err(failure) = tend(
                seat,
                stage,
                &mut release,
                told.as_ref(),
                &mut shell,
                &mut ready,
                &mut rewinding,
            )
        {
            if let Some(message) = failure {
                stage.failure(message);
            }
            void(seat, stage, ENDED);
            return Err(true);
        }
        let sig = match seat.feed().recv_timeout(POLL) {
            Ok(sig) => sig,
            Err(RecvTimeoutError::Timeout) => {
                if !stage.current() {
                    return Ok(());
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                if stage.current() {
                    stage.failure("The assistant's event feed disconnected.".into());
                    void(seat, stage, ENDED);
                    return Err(true);
                }
                return Ok(());
            }
        };
        if let Some(message) = terminal_failure(&sig, root, |cause| seat.engine_lost(cause)) {
            sink.accept(sig);
            stage.failure(message);
            void(seat, stage, ENDED);
            return Err(true);
        }
        let root_died =
            matches!(&sig, Signal::Transient(id, Transient::Died { .. }) if *id == root);
        if let Signal::Synced { agent, through } = &sig
            && *agent == root
        {
            synced = synced.max(*through);
        }
        if let Signal::Transient(id, Transient::ExchangeEnded) = &sig
            && *id == root
            && note == Note::Heard
        {
            note = Note::Read;
        }
        if let Signal::Commit(id, commit) = &sig
            && *id == root
        {
            for rec in commit.records() {
                match rec.value() {
                    Record::Control(Control::JobOpened) => {
                        release = Release::Taken;
                        if !stage.job_began(exarch::record::JobId::from(commit.number()).into()) {
                            return Ok(());
                        }
                    }
                    Record::Control(Control::JobSettled { job, stopped }) => {
                        pending = Some((commit.number(), *job, *stopped));
                    }
                    Record::Control(Control::ModelChanged { selected }) => {
                        stage.model_changed(selected.clone());
                    }
                    Record::Control(Control::Taken { posts })
                        if matches!(rewinding, Some(Rewinding::Posted(post))
                            if posts.into_iter().any(|taken| *taken == post)) =>
                    {
                        rewinding = Some(Rewinding::Taken);
                    }
                    // The attend thread records a command's outcome straight after its `Taken`.
                    Record::Transcript(Transcript::Rewound { .. })
                        if rewinding == Some(Rewinding::Taken) =>
                    {
                        rewinding = None;
                        rewound(seat, stage, &mut told, &mut shell);
                    }
                    Record::Forensic(Forensic::Error { .. })
                        if rewinding == Some(Rewinding::Taken) =>
                    {
                        rewinding = None;
                        stage.unrewound();
                    }
                    Record::Transcript(
                        Transcript::UserPrompt {
                            voice: Voice::Human,
                            preface: Some(_),
                            ..
                        }
                        | Transcript::Steering {
                            voice: Voice::Human,
                            preface: Some(_),
                            ..
                        },
                    ) => {
                        note = Note::Heard;
                        stage.heard();
                    }
                    _ => {}
                }
            }
        }
        sink.accept(sig);
        if root_died {
            if !stage.current() {
                return Ok(());
            }
            void(seat, stage, ENDED);
            return Err(false);
        }
        if let Some((commit, job, stopped)) = pending
            && commit <= synced
        {
            pending = None;
            if let Some(message) = drain_failures(seat, root, sink, &mut synced) {
                stage.failure(message);
                void(seat, stage, ENDED);
                return Err(true);
            }
            if note == Note::Read {
                told = Some(seat.shared());
                if shell == Shell::Restarted {
                    shell = Shell::Told;
                }
                note = Note::Unheard;
            }
            seat.settled();
            if let Some(message) = drain_failures(seat, root, sink, &mut synced) {
                stage.failure(message);
                void(seat, stage, ENDED);
                return Err(true);
            }
            stage.job_done(job.into(), stopped, seat.folders());
            release = Release::Shut;
        }
    }
}

/// Release the next job, or make the order heading the queue once no job can run and no
/// message is ahead of it. `ready` keeps a change prepared while the hold is refused; a
/// rewind is only posted, and `run` holds everything until the root answers it.
/// `Err(None)`: a change ended the conversation and said so.
fn tend<S: Seat>(
    seat: &mut S,
    stage: &impl Stage,
    release: &mut Release,
    told: Option<&Shared>,
    shell: &mut Shell,
    ready: &mut Option<(RequestId, S::Ready)>,
    rewinding: &mut Option<Rewinding>,
) -> Result<(), Option<String>> {
    loop {
        let Some(order) = stage.order() else {
            return open(seat, release);
        };
        // Behind a pending order, human messages wait in the window: `waiting` can only fall.
        match *release {
            Release::Taken => return Ok(()),
            _ if seat.waiting() => return open(seat, release),
            // Only `JobOpened` shows the release taken; until then, revoke again.
            Release::Open => match seat.revoke() {
                Some(Gate::Revoked) => *release = Release::Shut,
                Some(Gate::Shut | Gate::Busy) | None => return Ok(()),
            },
            Release::Shut => {}
        }
        let (request, change) = match order {
            Order::Change(request, change) => (request, change),
            Order::Rewind(_) => {
                *rewinding = stage.rewind().map_err(Some)?.map(Rewinding::Posted);
                return Ok(());
            }
        };
        let prepared = match ready.take() {
            Some((id, prepared)) if id == request => prepared,
            _ => seat.ready(&change),
        };
        let Some(mut hold) = seat.hold() else {
            *ready = Some((request, prepared));
            return Ok(());
        };
        let outcome = seat.change(prepared, &mut hold);
        drop(hold);
        let ends = outcome.ends();
        if seat.take_shell_restarted() {
            *shell = Shell::Restarted;
        }
        let preface = preface(seat, told, *shell);
        stage
            .changed(request, outcome, seat.folders(), preface)
            .map_err(Some)?;
        if ends {
            return Err(None);
        }
    }
}

fn open(seat: &impl Seat, release: &mut Release) -> Result<(), Option<String>> {
    if *release == Release::Shut {
        seat.release().map_err(Some)?;
        *release = Release::Open;
    }
    Ok(())
}

fn terminal_failure(
    sig: &Signal,
    root: AgentId,
    engine_lost: impl Fn(&Severed) -> String,
) -> Option<String> {
    match sig {
        Signal::Commit(id, commit) => commit.records().iter().find_map(|rec| match rec.value() {
            Record::Forensic(Forensic::TeardownFailed { failure }) => Some(failure.clone()),
            Record::Forensic(Forensic::EngineSevered { cause }) if *id == root => {
                Some(engine_lost(cause))
            }
            _ => None,
        }),
        Signal::Transient(_, Transient::Died { failures }) if !failures.is_empty() => {
            Some(failures.join("\n"))
        }
        _ => None,
    }
}

fn drain_failures(
    seat: &impl Seat,
    root: AgentId,
    sink: &mut impl Sink,
    synced: &mut u64,
) -> Option<String> {
    snapshot_failure(seat.feed().drain_pending(), root, sink, synced, |cause| {
        seat.engine_lost(cause)
    })
}

fn snapshot_failure(
    signals: Vec<Signal>,
    root: AgentId,
    sink: &mut impl Sink,
    synced: &mut u64,
    engine_lost: impl Fn(&Severed) -> String,
) -> Option<String> {
    let mut failure = None;
    for signal in signals {
        if let Signal::Synced { agent, through } = &signal
            && *agent == root
        {
            *synced = (*synced).max(*through);
        }
        if failure.is_none() {
            failure = terminal_failure(&signal, root, &engine_lost);
            if failure.is_none()
                && matches!(&signal, Signal::Transient(id, Transient::Died { .. }) if *id == root)
            {
                failure = Some("The assistant ended before its job could be certified.".into());
            }
        }
        sink.accept(signal);
    }
    failure
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::scripted_host;
    use exarch::provider::scripted::{Reply, Script};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;

    struct Ignore;
    impl Sink for Ignore {}

    /// Logs each transient it is handed.
    struct Accepting(Log);
    impl Sink for Accepting {
        fn transient(&mut self, _: AgentId, _: &Transient) {
            self.0.borrow_mut().push("accept".into());
        }
    }

    fn died(agent: AgentId, failures: &[&str]) -> Signal {
        Signal::Transient(
            agent,
            Transient::Died {
                failures: failures.iter().map(ToString::to_string).collect(),
            },
        )
    }

    type Log = Rc<RefCell<Vec<String>>>;

    struct FakeSeat<'a> {
        feed: &'a BusReceiver,
        root: AgentId,
        log: Log,
        /// Whether the root's gate admits a job.
        admit: Box<dyn Fn() -> bool + 'a>,
        /// What revoking finds.
        gate: Gate,
        waiting: Cell<bool>,
        hold: Box<dyn Fn() -> Option<Hold> + 'a>,
        /// Whether the next change restarts the shell.
        restarts: bool,
    }

    impl<'a> FakeSeat<'a> {
        fn new(feed: &'a BusReceiver, log: &Log, admit: impl Fn() -> bool + 'a) -> Self {
            Self {
                feed,
                root: AgentId::new(1),
                log: log.clone(),
                admit: Box::new(admit),
                gate: Gate::Revoked,
                waiting: Cell::new(false),
                hold: Box::new(|| None),
                restarts: false,
            }
        }
    }

    impl Seat for FakeSeat<'_> {
        fn root(&self) -> AgentId {
            self.root
        }
        fn feed(&self) -> &BusReceiver {
            self.feed
        }
        fn engine_lost(&self, _: &Severed) -> String {
            "engine".into()
        }
        fn release(&self) -> Result<(), String> {
            self.log.borrow_mut().push("release".into());
            if (self.admit)() {
                Ok(())
            } else {
                Err("refused".into())
            }
        }
        fn revoke(&self) -> Option<Gate> {
            self.log
                .borrow_mut()
                .push(format!("revoke {:?}", self.gate));
            Some(self.gate)
        }
        fn waiting(&self) -> bool {
            self.waiting.get()
        }
        fn folder_path(&self, _: &vm_manager::FolderName, _: &vm_manager::Share) -> String {
            String::new()
        }
        fn take_shell_restarted(&mut self) -> bool {
            std::mem::take(&mut self.restarts)
        }
        fn hold(&self) -> Option<Hold> {
            (self.hold)()
        }
        fn settled(&mut self) {
            self.log.borrow_mut().push("walk".into());
        }
        type Ready = FolderChange;
        fn ready(&mut self, change: &FolderChange) -> FolderChange {
            self.log.borrow_mut().push("ready".into());
            change.clone()
        }
        fn change(&mut self, change: FolderChange, _: &mut Hold) -> FolderOutcome {
            self.log.borrow_mut().push(format!("change {change:?}"));
            FolderOutcome::Refused {
                message: "nothing".into(),
            }
        }
        fn folders(&self) -> Vec<TenureDto> {
            Vec::new()
        }
        fn shared(&self) -> Shared {
            Shared::new()
        }
        fn invalidate(&mut self, _: &str) {
            self.log.borrow_mut().push("invalidate".into());
        }
    }

    struct FakeStage {
        log: Log,
        current: Rc<Cell<bool>>,
        after_done: Box<dyn Fn(usize)>,
        /// Whether the window still wants jobs.
        began: bool,
        orders: Rc<RefCell<VecDeque<Order>>>,
        prefaces: RefCell<Vec<Option<String>>>,
        /// Where a rewind is posted.
        root: Option<(exarch::port::Port, AgentId)>,
    }

    impl FakeStage {
        fn new(log: &Log) -> Self {
            Self {
                log: log.clone(),
                current: Rc::new(Cell::new(true)),
                after_done: Box::new(|_| {}),
                began: true,
                orders: Rc::default(),
                prefaces: RefCell::default(),
                root: None,
            }
        }
    }

    impl Stage for FakeStage {
        fn current(&self) -> bool {
            self.current.get()
        }
        fn failure(&self, message: String) {
            self.log.borrow_mut().push(format!("failure: {message}"));
        }
        fn folders(&self, _: Vec<TenureDto>) {
            self.log.borrow_mut().push("folders".into());
        }
        fn job_began(&self, _: JobId) -> bool {
            self.log.borrow_mut().push("began".into());
            self.began
        }
        fn job_done(&self, _: JobId, stopped: bool, _: Vec<TenureDto>) {
            let done = {
                let mut log = self.log.borrow_mut();
                log.push(format!("done stopped={stopped}"));
                log.iter().filter(|e| e.starts_with("done")).count()
            };
            (self.after_done)(done);
        }
        fn order(&self) -> Option<Order> {
            self.orders.borrow().front().cloned()
        }
        fn changed(
            &self,
            _: RequestId,
            _: FolderOutcome,
            _: Vec<TenureDto>,
            preface: Option<String>,
        ) -> Result<(), String> {
            self.prefaces.borrow_mut().push(preface);
            self.orders.borrow_mut().pop_front();
            self.log.borrow_mut().push("changed".into());
            Ok(())
        }
        fn rewind(&self) -> Result<Option<PostId>, String> {
            let Some(Order::Rewind(turn)) = self.order() else {
                return Ok(None);
            };
            self.log.borrow_mut().push(format!("rewind {turn}"));
            let (port, root) = self.root.as_ref().expect("a rewind is posted to a root");
            let rewind = exarch::port::Command::Rewrite(exarch::port::Rewrite::Rewind(turn));
            port.command(*root, rewind)
                .map(Some)
                .map_err(|why| why.to_string())
        }
        fn rewound(&self, preface: Option<String>) {
            self.prefaces.borrow_mut().push(preface);
            self.orders.borrow_mut().pop_front();
            self.log.borrow_mut().push("rewound".into());
        }
        fn unrewound(&self) {
            self.orders.borrow_mut().pop_front();
            self.log.borrow_mut().push("unrewound".into());
        }
        fn heard(&self) {
            self.log.borrow_mut().push("heard".into());
        }
        fn model_changed(&self, _: exarch::provider::Selected) {
            self.log.borrow_mut().push("model_changed".into());
        }
    }

    fn withdrawal() -> Order {
        let request = serde_json::from_str("7").expect("a safe request number");
        let change =
            serde_json::from_str(r#"{"change": "withdraw", "tenure": 0, "survivors": "spare"}"#)
                .expect("a withdrawal");
        Order::Change(request, change)
    }

    #[test]
    fn a_change_waits_for_a_taken_release_then_revokes_an_unused_one_and_holds() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-change").expect("run directory");
        let host = scripted_host(&run_dir, None, Script::new());
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let stage = FakeStage::new(&log);
        stage.orders.borrow_mut().push_back(withdrawal());
        let mut seat = FakeSeat::new(&rx, &log, || true);
        seat.hold = Box::new(|| host.try_hold());

        let mut ready = None;
        let mut release = Release::Taken;
        let mut step = |release: &mut Release, seat: &mut FakeSeat<'_>| {
            tend(
                seat,
                &stage,
                release,
                Some(&Shared::new()),
                &mut Shell::Original,
                &mut ready,
                &mut None,
            )
        };
        assert_eq!(step(&mut release, &mut seat), Ok(()));
        assert!(log.borrow().is_empty(), "a taken release is awaited");

        seat.waiting.set(true);
        release = Release::Open;
        assert_eq!(step(&mut release, &mut seat), Ok(()));
        assert!(log.borrow().is_empty(), "messages ahead keep the release");

        seat.waiting.set(false);
        for gate in [Gate::Busy, Gate::Shut] {
            seat.gate = gate;
            assert_eq!(step(&mut release, &mut seat), Ok(()));
            assert!(
                release == Release::Open,
                "only `JobOpened` shows the release taken"
            );
        }

        seat.gate = Gate::Revoked;
        assert_eq!(step(&mut release, &mut seat), Ok(()));
        assert_eq!(
            *log.borrow(),
            [
                "revoke Busy",
                "revoke Shut",
                "revoke Revoked",
                "ready",
                "change Withdraw { tenure: TenureId(0), survivors: Spare }",
                "changed",
                "release",
            ]
        );
        assert!(release == Release::Open);
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn a_change_is_prepared_once_and_kept_while_the_hold_is_refused() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-ready").expect("run directory");
        let host = scripted_host(&run_dir, None, Script::new());
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let stage = FakeStage::new(&log);
        stage.orders.borrow_mut().push_back(withdrawal());
        let refused = Cell::new(true);
        let mut seat = FakeSeat::new(&rx, &log, || true);
        seat.hold = Box::new(|| (!refused.replace(false)).then(|| host.try_hold()).flatten());
        let (mut release, mut ready) = (Release::Shut, None);
        for _ in 0..2 {
            assert_eq!(
                tend(
                    &mut seat,
                    &stage,
                    &mut release,
                    Some(&Shared::new()),
                    &mut Shell::Original,
                    &mut ready,
                    &mut None,
                ),
                Ok(())
            );
        }
        assert_eq!(
            *log.borrow(),
            [
                "ready",
                "change Withdraw { tenure: TenureId(0), survivors: Spare }",
                "changed",
                "release",
            ]
        );
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn a_restart_is_told_with_every_change_until_a_telling_is_read() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-restart").expect("run directory");
        let host = scripted_host(&run_dir, None, Script::new());
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let stage = FakeStage::new(&log);
        stage
            .orders
            .borrow_mut()
            .extend([withdrawal(), withdrawal()]);
        let mut seat = FakeSeat::new(&rx, &log, || true);
        seat.hold = Box::new(|| host.try_hold());
        seat.restarts = true;
        let (mut release, mut shell) = (Release::Shut, Shell::Original);
        assert_eq!(
            tend(
                &mut seat,
                &stage,
                &mut release,
                Some(&Shared::new()),
                &mut shell,
                &mut None,
                &mut None,
            ),
            Ok(())
        );
        let prefaces = stage.prefaces.borrow();
        assert_eq!(prefaces.len(), 2, "both changes are made");
        for preface in prefaces.iter() {
            let preface = preface.as_deref().expect("a restart is told");
            assert!(preface.contains("shell restarted"), "{preface}");
        }
        assert!(shell == Shell::Restarted, "owed until a telling is read");
        drop(prefaces);
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn messages_ahead_of_a_change_are_released_first() {
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let stage = FakeStage::new(&log);
        stage.orders.borrow_mut().push_back(withdrawal());
        let mut seat = FakeSeat::new(&rx, &log, || true);
        seat.waiting.set(true);
        let mut release = Release::Shut;
        assert_eq!(
            tend(
                &mut seat,
                &stage,
                &mut release,
                Some(&Shared::new()),
                &mut Shell::Original,
                &mut None,
                &mut None,
            ),
            Ok(())
        );
        assert_eq!(*log.borrow(), ["release"]);
        assert!(release == Release::Open);
    }

    /// A refusal must not pass for a cut, nor anything run before the root answers.
    #[test]
    fn a_rewind_holds_the_queue_until_the_root_makes_or_refuses_it() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-rewind").expect("run directory");
        let host = scripted_host(
            &run_dir,
            None,
            Script::new()
                .then(Reply::text("one"))
                .then(Reply::text("two")),
        );
        let (port, root) = (host.port(), host.children()[0]);
        port.submit(root, "first".into(), None).expect("live root");
        let log = Log::default();
        let mut seat = FakeSeat::new(host.feed(), &log, || host.release(root));
        seat.root = root;
        let mut stage = FakeStage::new(&log);
        stage.root = Some((port.clone(), root));
        let (orders, current) = (stage.orders.clone(), stage.current.clone());
        // Turn 9 was never opened; turn 1 was. The second prompt waits for both answers.
        stage.after_done = Box::new(move |done| match done {
            1 => {
                orders
                    .borrow_mut()
                    .extend([Order::Rewind(9), Order::Rewind(1)]);
                port.submit(root, "second".into(), None)
                    .expect("a settled root takes a prompt");
            }
            _ => current.set(false),
        });

        assert_eq!(run(&mut seat, &stage, &mut Ignore), Ok(()));

        assert_eq!(
            *log.borrow(),
            [
                "release",
                "began",
                "walk",
                "done stopped=false",
                "rewind 9",
                "unrewound",
                "rewind 1",
                "rewound",
                "release",
                "began",
                "walk",
                "done stopped=false",
                "release",
            ]
        );
        assert!(
            matches!(stage.prefaces.borrow().as_slice(), [Some(_)]),
            "only the cut owes a telling"
        );
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    /// The cut may take the opening preface and a restart's notice alike.
    #[test]
    fn a_made_rewind_tells_the_whole_map_and_a_told_restart_afresh() {
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let stage = FakeStage::new(&log);
        let seat = FakeSeat::new(&rx, &log, || true);
        let (mut told, mut shell) = (Some(seat.shared()), Shell::Told);
        rewound(&seat, &stage, &mut told, &mut shell);
        assert!(
            told.is_none(),
            "what the agent read is unknown until it reads again"
        );
        assert!(shell == Shell::Restarted);
        let prefaces = stage.prefaces.borrow();
        let [Some(preface)] = prefaces.as_slice() else {
            panic!("a telling is owed: {prefaces:?}");
        };
        assert!(
            preface.contains("no folders are currently shared"),
            "{preface}"
        );
        assert!(preface.contains("shell restarted"), "{preface}");
    }

    #[test]
    fn each_release_admits_one_job_and_each_settlement_is_walked_before_the_next() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-two-jobs").expect("run directory");
        let host = scripted_host(
            &run_dir,
            None,
            Script::new()
                .then(Reply::text("one"))
                .then(Reply::text("two")),
        );
        let (port, root) = (host.port(), host.children()[0]);
        port.submit(root, "first".into(), None).expect("live root");
        let log = Log::default();
        let mut seat = FakeSeat::new(host.feed(), &log, || host.release(root));
        seat.root = root;
        let mut stage = FakeStage::new(&log);
        let current = stage.current.clone();
        let prompter = port;
        // The second prompt arrives once the first job is reported; the second report ends the run.
        stage.after_done = Box::new(move |done| match done {
            1 => prompter
                .submit(root, "second".into(), None)
                .expect("a settled root takes a prompt"),
            _ => current.set(false),
        });

        assert_eq!(run(&mut seat, &stage, &mut Ignore), Ok(()));

        assert_eq!(
            *log.borrow(),
            [
                "release",
                "began",
                "walk",
                "done stopped=false",
                "release",
                "began",
                "walk",
                "done stopped=false",
                "release",
            ]
        );
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    fn settlement() -> (AgentId, exarch::record::Commit) {
        let dir = ral_core::own::OwnDir::for_test("gate-watermark-source").unwrap();
        let host = scripted_host(&dir, None, Script::new().then(Reply::text("one")));
        let root = host.children()[0];
        host.port().submit(root, "work".into(), None).unwrap();
        assert!(host.release(root));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let settled = loop {
            if let Signal::Commit(id, commit) = host
                .feed()
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap()
                && id == root
                && commit.records().iter().any(|record| {
                    matches!(record.value(), Record::Control(Control::JobSettled { .. }))
                })
            {
                break commit;
            }
        };
        assert_eq!(host.end(), Vec::<String>::new());
        (root, settled)
    }

    #[test]
    fn settlement_waits_for_its_root_watermark_and_failed_sync_never_walks_or_releases() {
        let (root, settled) = settlement();
        for certify in [None, Some(false), Some(true)] {
            let (tx, rx) = exarch::port::channel();
            let log = Log::default();
            let mut seat = FakeSeat::new(&rx, &log, || true);
            seat.root = root;
            let mut stage = FakeStage::new(&log);
            let current = stage.current.clone();
            stage.after_done = Box::new(move |_| current.set(false));
            tx.send_signal(Signal::Commit(root, settled.clone()))
                .unwrap();
            tx.send_signal(Signal::Synced {
                agent: root,
                through: settled.number() - 1,
            })
            .unwrap();
            tx.send_signal(Signal::Synced {
                agent: AgentId::new(root.get() + 1),
                through: u64::MAX,
            })
            .unwrap();
            match certify {
                Some(true) => tx
                    .send_signal(Signal::Synced {
                        agent: root,
                        through: settled.number(),
                    })
                    .unwrap(),
                Some(false) => tx.send_signal(died(root, &["sync failed"])).unwrap(),
                None => {}
            }
            drop(tx);
            let result = run(&mut seat, &stage, &mut Ignore);
            match certify {
                Some(true) => {
                    assert_eq!(result, Ok(()));
                    assert_eq!(
                        *log.borrow(),
                        ["release", "walk", "done stopped=false", "release"]
                    );
                }
                Some(false) => {
                    assert_eq!(result, Err(true));
                    assert_eq!(
                        *log.borrow(),
                        ["release", "failure: sync failed", "invalidate", "folders"]
                    );
                }
                None => {
                    assert_eq!(result, Err(true));
                    assert_eq!(
                        *log.borrow(),
                        [
                            "release",
                            "failure: The assistant's event feed disconnected.",
                            "invalidate",
                            "folders",
                        ]
                    );
                }
            }
        }
    }

    #[test]
    fn failure_drains_retain_the_root_watermark_without_confusing_agents_or_regressing() {
        let root = AgentId::new(1);
        let mut synced = 3;
        assert!(
            snapshot_failure(
                vec![
                    Signal::Synced {
                        agent: root,
                        through: 9
                    },
                    Signal::Synced {
                        agent: AgentId::new(2),
                        through: u64::MAX
                    },
                    Signal::Synced {
                        agent: root,
                        through: 4
                    },
                ],
                root,
                &mut Ignore,
                &mut synced,
                |_| unreachable!(),
            )
            .is_none()
        );
        assert_eq!(synced, 9);
    }

    #[test]
    fn a_refused_first_release_fails_before_any_job_begins() {
        let (_tx, rx) = exarch::port::channel();
        let log = Log::default();
        let mut seat = FakeSeat::new(&rx, &log, || false);
        assert_eq!(
            run(&mut seat, &FakeStage::new(&log), &mut Ignore),
            Err(true)
        );
        assert_eq!(
            *log.borrow(),
            ["release", "failure: refused", "invalidate", "folders"]
        );
    }

    #[test]
    fn a_root_death_voids_the_accounts_unless_the_window_has_moved_on() {
        for (current, expected) in [(true, Err(false)), (false, Ok(()))] {
            let (tx, rx) = exarch::port::channel();
            let log = Log::default();
            let mut seat = FakeSeat::new(&rx, &log, || true);
            let stage = FakeStage::new(&log);
            stage.current.set(current);
            tx.send_signal(Signal::Transient(
                seat.root,
                Transient::Died { failures: vec![] },
            ))
            .expect("feed is open");
            assert_eq!(run(&mut seat, &stage, &mut Ignore), expected);
            let voided: &[&str] = if current {
                &["release", "invalidate", "folders"]
            } else {
                &["release"]
            };
            assert_eq!(*log.borrow(), voided);
        }
    }

    #[test]
    fn a_helper_failure_queued_during_the_walk_is_found_by_the_post_walk_snapshot() {
        let (tx, rx) = exarch::port::channel();
        tx.send_signal(died(AgentId::new(2), &["uncertified"]))
            .unwrap();
        let found = snapshot_failure(
            rx.drain_pending(),
            AgentId::new(1),
            &mut Ignore,
            &mut 0,
            |_| unreachable!(),
        );
        assert_eq!(found.as_deref(), Some("uncertified"));
    }

    #[test]
    fn a_death_with_failures_names_them_whoever_died() {
        let root = AgentId::new(1);
        for agent in [root, AgentId::new(2)] {
            let found = terminal_failure(&died(agent, &["a", "b"]), root, |_| unreachable!());
            assert_eq!(found.as_deref(), Some("a\nb"));
        }
        assert_eq!(
            terminal_failure(&died(root, &[]), root, |_| unreachable!()),
            None
        );
    }

    #[test]
    fn the_root_dying_invalidates_a_snapshot() {
        let root = AgentId::new(1);
        let snapshot =
            |signals| snapshot_failure(signals, root, &mut Ignore, &mut 0, |_| unreachable!());
        assert!(snapshot(vec![died(root, &[])]).is_some());
        assert_eq!(
            snapshot(vec![died(root, &["boom"])]).as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn a_terminal_signal_reaches_the_sink_before_the_failure_is_published() {
        let (tx, rx) = exarch::port::channel();
        let log = Log::default();
        let mut seat = FakeSeat::new(&rx, &log, || true);
        tx.send_signal(died(AgentId::new(2), &["uncertified"]))
            .expect("feed is open");
        assert_eq!(
            run(
                &mut seat,
                &FakeStage::new(&log),
                &mut Accepting(log.clone())
            ),
            Err(true)
        );
        assert_eq!(
            *log.borrow(),
            [
                "release",
                "accept",
                "failure: uncertified",
                "invalidate",
                "folders"
            ]
        );
    }

    #[test]
    fn a_window_that_declines_a_job_ends_the_run_without_a_failure() {
        let run_dir = ral_core::own::OwnDir::for_test("gate-declined-job").expect("run directory");
        let host = scripted_host(&run_dir, None, Script::new().then(Reply::text("one")));
        let (port, root) = (host.port(), host.children()[0]);
        port.submit(root, "first".into(), None).expect("live root");
        let log = Log::default();
        let mut seat = FakeSeat::new(host.feed(), &log, || host.release(root));
        seat.root = root;
        let mut stage = FakeStage::new(&log);
        stage.began = false;

        assert_eq!(run(&mut seat, &stage, &mut Ignore), Ok(()));
        assert_eq!(*log.borrow(), ["release", "began"]);
        drop(seat);
        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn only_terminal_verdicts_invalidate_a_snapshot() {
        let root = AgentId::new(1);
        let helper = AgentId::new(2);
        let signals = vec![
            Signal::Transient(
                helper,
                Transient::Elided {
                    text: "presentation elided".into(),
                },
            ),
            Signal::Transient(helper, Transient::Died { failures: vec![] }),
        ];
        assert!(
            snapshot_failure(signals, root, &mut Ignore, &mut 0, |_| "engine".into()).is_none()
        );
    }
}
