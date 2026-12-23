use crate::assistant::gate::Order;
use crate::wire::{FolderChange, JobId, RequestId, TenureId, WindowReport};
use exarch::port::{Command, Port, Refused, Rewrite, WithdrawalFailed};
use exarch::provider::Holdings;
use exarch::record::{AgentId, PostId};
use ral_core::sync::LockExt;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

/// Credential scrub runs once before threads; every command shares its outcome.
pub(crate) struct Accounts(Result<Holdings, String>);

impl Accounts {
    pub(crate) fn new(resolved: Result<Holdings, String>) -> Self {
        Self(resolved)
    }

    pub(crate) fn resolved(&self) -> Result<&Holdings, String> {
        self.0.as_ref().map_err(Clone::clone)
    }
}

#[derive(Default)]
pub(crate) struct Running(pub(crate) Arc<Mutex<Owner>>);

pub(crate) enum Owner {
    Open(Option<Handle>),
    Closing,
}

impl Default for Owner {
    fn default() -> Self {
        Self::Open(None)
    }
}

impl Owner {
    pub(crate) fn current(&self) -> Option<&Handle> {
        match self {
            Self::Open(handle) => handle.as_ref(),
            Self::Closing => None,
        }
    }

    pub(crate) fn open(&mut self) -> Option<&mut Option<Handle>> {
        match self {
            Self::Open(handle) => Some(handle),
            Self::Closing => None,
        }
    }

    pub(crate) fn owned_by(&self, generation: u64) -> Option<&Handle> {
        self.current().filter(|h| h.generation == generation)
    }

    pub(crate) fn owned_by_mut(&mut self, generation: u64) -> Option<&mut Handle> {
        self.open()?.as_mut().filter(|h| h.generation == generation)
    }
}

/// Only the first close owns shutdown; consume it outside the owner lock.
#[must_use]
pub(crate) struct Close(Option<Handle>);

impl Close {
    pub(crate) fn wait(self) {
        let Some(handle) = self.0 else { return };
        let join = handle.stop();
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = join.join();
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }
}

impl Running {
    /// Atomically forbid registration and hand shutdown to the first caller.
    pub(crate) fn begin_close(&self) -> Option<Close> {
        let previous = std::mem::replace(&mut *self.0.lock_ignore_poison(), Owner::Closing);
        match previous {
            Owner::Open(handle) => Some(Close(handle)),
            Owner::Closing => None,
        }
    }
}

/// A human's message or order, in the order given.
pub(crate) enum Ingress {
    Message(String),
    Order(Order),
}

/// The harness's note of what is shared, owed to the agent's next human message.
#[derive(Default)]
enum Preface {
    #[default]
    Quiet,
    Due(String),
    /// Attached to a queued message: owed again if that message is recalled.
    Sent(String),
}

impl Preface {
    fn attach(&mut self) -> Option<String> {
        match std::mem::take(self) {
            Self::Due(note) => {
                *self = Self::Sent(note.clone());
                Some(note)
            }
            unowed => {
                *self = unowed;
                None
            }
        }
    }

    fn recalled(&mut self) {
        if let Self::Sent(note) = self {
            *self = Self::Due(std::mem::take(note));
        }
    }

    /// A note already owed or sent with the same text stands.
    fn renew(&mut self, note: Option<String>) {
        match (&*self, note) {
            (Self::Due(owed) | Self::Sent(owed), Some(note)) if *owed == note => {}
            (_, Some(note)) => *self = Self::Due(note),
            (_, None) => *self = Self::Quiet,
        }
    }
}

const ENDED: &str = "This conversation has ended; nothing was sent or changed. \
                     Start a new conversation to continue.";

const REWINDING: &str = "The conversation is being rewound, so this message was not sent. \
                         Send it again once the rewind is made or refused.";

/// The root agent's life as the window sees it: ending a booting machine is final.
#[derive(Default)]
enum Root {
    #[default]
    Booting,
    Running(Port, AgentId),
    Ended,
}

impl Root {
    fn running(&self) -> Option<(&Port, AgentId)> {
        match self {
            Self::Running(port, agent) => Some((port, *agent)),
            Self::Booting | Self::Ended => None,
        }
    }
}

/// One ordered ingress: messages go to the root's mailbox until an order is queued, then
/// wait behind it until it is made. No message waits behind a rewind: what it would meet,
/// the cut context or the uncut, is unknown until the agent answers.
#[derive(Default)]
pub(crate) struct Inlet {
    root: Root,
    /// From the oldest pending order on; while booting, everything.
    held: VecDeque<Ingress>,
    preface: Preface,
}

impl Inlet {
    pub(crate) fn steer(&mut self, text: String) -> Result<(), String> {
        let rewinding =
            (self.held.iter()).any(|item| matches!(item, Ingress::Order(Order::Rewind(_))));
        match &self.root {
            Root::Ended => Err(ENDED.into()),
            _ if rewinding => Err(REWINDING.into()),
            Root::Running(port, agent) if self.held.is_empty() => port
                .submit(*agent, text, self.preface.attach())
                .map(drop)
                .map_err(refused_message),
            Root::Booting | Root::Running(..) => {
                self.held.push_back(Ingress::Message(text));
                Ok(())
            }
        }
    }

    pub(crate) fn change(
        &mut self,
        request: RequestId,
        change: FolderChange,
    ) -> Result<(), String> {
        if matches!(self.root, Root::Ended) {
            return Err(ENDED.into());
        }
        let pending = (self.held.iter())
            .any(|item| matches!(item, Ingress::Order(Order::Change(id, _)) if *id == request));
        if pending {
            return Err(format!(
                "Folder request {request} is already waiting, so this one was not queued. \
                 Give each request a number of its own."
            ));
        }
        self.held
            .push_back(Ingress::Order(Order::Change(request, change)));
        Ok(())
    }

    /// Queues a rewind to before `turn`, refused unless the agent rests with no message waiting:
    /// a job or message ahead of it would run only to be cut.
    pub(crate) fn rewind(&mut self, turn: u64) -> Result<(), String> {
        let (port, agent) = match &self.root {
            Root::Running(port, agent) => (port, *agent),
            Root::Booting => {
                return Err("The assistant is still starting up; nothing was rewound.".into());
            }
            Root::Ended => return Err(ENDED.into()),
        };
        if !self.queued().is_empty() {
            return Err("Messages are waiting to be sent, so nothing was rewound. \
                        Take them back with Edit, or let them run, then rewind."
                .into());
        }
        if !port.row(agent).is_some_and(|row| row.waiting_for_input) {
            return Err("The assistant is still working, so nothing was rewound. \
                        Stop it or let it finish, then rewind."
                .into());
        }
        self.held.push_back(Ingress::Order(Order::Rewind(turn)));
        Ok(())
    }

    /// The messages not yet taken up, oldest first.
    pub(crate) fn queued(&self) -> Vec<String> {
        let mailbox = (self.root.running())
            .and_then(|(port, agent)| port.recallable(agent).ok())
            .unwrap_or_default();
        let held = self.held.iter().filter_map(|item| match item {
            Ingress::Message(text) => Some(text.clone()),
            Ingress::Order(_) => None,
        });
        mailbox.into_iter().chain(held).collect()
    }

    /// Withdraws the mailbox's messages, then the held ones; orders stay queued.
    pub(crate) fn recall(&mut self) -> Result<Vec<String>, String> {
        let mailbox = match self.root.running() {
            Some((port, agent)) => port.recall(agent).map_err(withdrawal_message)?,
            None => Vec::new(),
        };
        Ok(self.withdraw(mailbox))
    }

    /// Stops `job` and, if it was the root's, withdraws as `recall` does.
    pub(crate) fn stop(&mut self, job: JobId) -> Result<Vec<String>, String> {
        let Some((port, agent)) = self.root.running() else {
            return Ok(Vec::new());
        };
        let stopped = port.stop(agent, job.into()).map_err(withdrawal_message)?;
        Ok(stopped.map_or_default(|mailbox| self.withdraw(mailbox)))
    }

    fn withdraw(&mut self, mut mailbox: Vec<String>) -> Vec<String> {
        if !mailbox.is_empty() {
            self.preface.recalled();
        }
        for item in std::mem::take(&mut self.held) {
            match item {
                Ingress::Message(text) => mailbox.push(text),
                order @ Ingress::Order(_) => self.held.push_back(order),
            }
        }
        mailbox
    }

    /// The order heading the queue, once the machine runs.
    pub(crate) fn pending(&self) -> Option<Order> {
        self.root.running()?;
        match self.held.front()? {
            Ingress::Order(order) => Some(order.clone()),
            Ingress::Message(_) => None,
        }
    }

    /// Hands over from booting with what is shared to tell; `false` if the conversation was
    /// ended meanwhile, when nothing is forwarded.
    pub(crate) fn install(
        &mut self,
        port: Port,
        agent: AgentId,
        preface: Option<String>,
    ) -> Result<bool, String> {
        if matches!(self.root, Root::Ended) {
            return Ok(false);
        }
        self.root = Root::Running(port, agent);
        self.preface.renew(preface);
        self.forward().map(|()| true)
    }

    /// Retires the change `request` once made, with what is shared now to tell.
    pub(crate) fn advance(
        &mut self,
        request: RequestId,
        preface: Option<String>,
    ) -> Result<(), String> {
        if matches!(self.held.front(), Some(Ingress::Order(Order::Change(id, _))) if *id == request)
        {
            self.held.pop_front();
        }
        self.preface.renew(preface);
        self.forward()
    }

    /// Posts the rewind heading the queue, which stays there until the agent answers it.
    pub(crate) fn post_rewind(&self) -> Result<Option<PostId>, String> {
        let (Some((port, agent)), Some(Ingress::Order(Order::Rewind(turn)))) =
            (self.root.running(), self.held.front())
        else {
            return Ok(None);
        };
        port.command(agent, Command::Rewrite(Rewrite::Rewind(*turn)))
            .map(Some)
            .map_err(|why| format!("The rewind could not be made: {why}."))
    }

    /// Retires the rewind heading the queue once made, with what is shared now to tell.
    pub(crate) fn rewound(&mut self, preface: Option<String>) {
        self.retire_rewind();
        self.preface.renew(preface);
    }

    /// The agent's context was folded, so what is shared is told again.
    pub(crate) fn folded(&mut self, preface: Option<String>) {
        self.preface.renew(preface);
    }

    /// Retires the rewind heading the queue, which the agent refused: what it knows stands.
    pub(crate) fn unrewound(&mut self) {
        self.retire_rewind();
    }

    fn retire_rewind(&mut self) {
        if matches!(self.held.front(), Some(Ingress::Order(Order::Rewind(_)))) {
            self.held.pop_front();
        }
    }

    /// The agent has taken up the note.
    pub(crate) fn heard(&mut self) {
        self.preface = Preface::Quiet;
    }

    /// Submits the held messages up to the next order; one not queued stays held, and shown.
    fn forward(&mut self) -> Result<(), String> {
        let Some((port, agent)) = self.root.running() else {
            return Ok(());
        };
        while let Some(Ingress::Message(text)) = self.held.front() {
            let submitted = port.submit(agent, text.clone(), self.preface.attach());
            // `Unsynced` was queued all the same.
            if matches!(submitted, Ok(_) | Err(Refused::Unsynced(_))) {
                self.held.pop_front();
            }
            submitted.map_err(refused_message)?;
        }
        Ok(())
    }

    fn ended(&self) -> bool {
        matches!(self.root, Root::Ended)
    }

    pub(crate) fn end(&mut self) {
        if let Root::Running(port, agent) = std::mem::replace(&mut self.root, Root::Ended) {
            let _ended = port.end(agent);
        }
    }

    pub(crate) fn switch_model(&self, pick: exarch::provider::Pick) -> Result<(), String> {
        match &self.root {
            Root::Running(port, agent) => port
                .command(*agent, exarch::port::Command::Model(pick))
                .map(drop)
                .map_err(refused_message),
            Root::Booting => Err(
                "The assistant is still starting up; try switching models once it is ready.".into(),
            ),
            Root::Ended => Err(ENDED.into()),
        }
    }
}

pub(super) fn refused_message(why: Refused) -> String {
    match why {
        Refused::Ended => "The assistant has finished; this message was not sent.",
        Refused::Resting => "The assistant cannot accept this message now; this message was not sent.",
        Refused::SelfTarget => "The assistant cannot send a message to itself; this message was not sent.",
        Refused::Failed(why) => return format!("The assistant could not confirm this message was queued: {why}. Do not resend it automatically; check the run log first."),
        Refused::Unsynced(_) => "This message was queued and may already have been read, but saving the conversation failed. Do not send it again automatically; review what happened before continuing.",
    }
    .to_string()
}

pub(super) fn withdrawal_message(why: WithdrawalFailed) -> String {
    match why {
        WithdrawalFailed::Ended(_) => "The assistant has finished; this request could not take back its queued messages.",
        WithdrawalFailed::Unavailable(_) => "Saving the conversation failed; stopping or taking messages back may already have happened. This operation cannot be confirmed; do not automatically repeat it or resend messages.",
    }
    .to_string()
}

/// Generation gates publication; the window's attempt gates incoming messages.
pub(crate) struct Handle {
    pub(crate) generation: u64,
    pub(crate) attempt: String,
    pub(crate) inlet: Inlet,
    pub(crate) join: JoinHandle<()>,
    /// Ending, restart and close stop it; the worker's start then stands down.
    pub(crate) baseline_stop: crate::folder::manifest::Stop,
}

impl Handle {
    /// False once ended: the worker then only winds down, still holding the slot.
    pub(crate) fn live(&self) -> bool {
        !self.inlet.ended()
    }

    /// Winds the worker down without joining it.
    pub(crate) fn end(&mut self) {
        self.inlet.end();
        self.baseline_stop.stop();
    }

    pub(crate) fn stop(mut self) -> JoinHandle<()> {
        self.end();
        self.join
    }
}

pub(crate) struct Held {
    /// Kept after worker exit so held report cards remain openable.
    pub(crate) folder: PathBuf,
    pub(crate) report: WindowReport,
}

/// The accounts the window shows, by tenure.
#[derive(Default)]
pub(crate) struct Review(pub(crate) Mutex<BTreeMap<TenureId, Held>>);

/// Single-flight sign-in avoids competing for the loopback port.
#[derive(Default)]
pub(crate) struct SignIn(pub(crate) Mutex<Option<Arc<AtomicBool>>>);

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::folder::manifest::Stop;
    use crate::test_fixture::scripted_host;
    use exarch::provider::scripted::{Reply, Script};

    fn handle(generation: u64, inlet: Inlet) -> (Handle, Stop) {
        let stop = Stop::default();
        let handle = Handle {
            generation,
            attempt: "attempt".into(),
            inlet,
            join: std::thread::spawn(|| {}),
            baseline_stop: stop.clone(),
        };
        (handle, stop)
    }

    #[test]
    fn begin_close_hands_shutdown_to_exactly_one_caller() {
        let (registered, stop) = handle(1, Inlet::default());
        let running = Running(Arc::new(Mutex::new(Owner::Open(Some(registered)))));

        let close = running
            .begin_close()
            .expect("the first close owns shutdown");
        assert!(running.begin_close().is_none());
        assert!(
            !stop.is_stopped(),
            "stopping waits for the owner of shutdown"
        );
        close.wait();
        assert!(stop.is_stopped());
        assert!(running.begin_close().is_none());
    }

    #[test]
    fn closing_an_empty_window_still_forbids_registration() {
        let running = Running::default();
        running.begin_close().expect("the first close").wait();
        assert!(running.0.lock_ignore_poison().open().is_none());
    }

    #[test]
    fn a_generation_owns_the_window_until_it_is_closing() {
        let (registered, _) = handle(7, Inlet::default());
        let mut owner = Owner::Open(Some(registered));
        assert!(owner.owned_by(7).is_some());
        assert!(owner.owned_by_mut(7).is_some());
        assert!(owner.owned_by(8).is_none());
        assert!(owner.owned_by_mut(8).is_none());

        owner = Owner::Closing;
        assert!(owner.current().is_none());
        assert!(owner.owned_by(7).is_none());
        assert!(owner.owned_by_mut(7).is_none());
    }

    #[test]
    fn a_booting_inlet_holds_messages_until_the_port_is_installed() {
        let run_dir = ral_core::own::OwnDir::for_test("inlet-install").expect("run directory");
        let host = scripted_host(&run_dir, Script::new().then(Reply::text("done")));
        let (port, root) = (host.port(), host.children()[0]);

        let mut inlet = Inlet::default();
        inlet.steer("first".into()).expect("held");
        inlet.steer("second".into()).expect("held");
        assert_eq!(inlet.queued(), ["first", "second"]);
        assert_eq!(inlet.recall().unwrap(), ["first", "second"]);
        assert_eq!(inlet.queued(), Vec::<String>::new());

        inlet.steer("held".into()).expect("held");
        assert_eq!(port.queued(root).unwrap(), Vec::<String>::new());
        inlet
            .install(port.clone(), root, Some("note".into()))
            .expect("installed");
        assert_eq!(port.queued(root).unwrap(), ["held"]);
        assert_eq!(inlet.queued(), ["held"]);

        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn a_conversation_ended_while_booting_stands_down_at_install_and_forwards_nothing() {
        let run_dir =
            ral_core::own::OwnDir::for_test("inlet-ended-booting").expect("run directory");
        let host = scripted_host(&run_dir, Script::new());
        let (port, root) = (host.port(), host.children()[0]);

        let mut inlet = Inlet::default();
        inlet.steer("held".into()).expect("held");
        inlet.end();
        assert_eq!(inlet.install(port.clone(), root, None), Ok(false));
        assert_eq!(port.queued(root).unwrap(), Vec::<String>::new());

        let (request, withdrawal) = change("1");
        assert_eq!(inlet.steer("late".into()), Err(ENDED.into()));
        assert_eq!(inlet.change(request, withdrawal), Err(ENDED.into()));
        assert!(inlet.pending().is_none());

        assert_eq!(host.end(), Vec::<String>::new());
    }

    fn change(request: &str) -> (RequestId, FolderChange) {
        let request = serde_json::from_str(request).expect("a safe request number");
        let change = serde_json::from_str(r#"{"change":"withdraw","tenure":0,"survivors":"stop"}"#)
            .expect("a withdrawal");
        (request, change)
    }

    #[test]
    fn messages_behind_a_folder_change_wait_for_it_and_recall_leaves_it_queued() {
        let run_dir = ral_core::own::OwnDir::for_test("inlet-fifo").expect("run directory");
        let host = scripted_host(&run_dir, Script::new());
        let (port, root) = (host.port(), host.children()[0]);
        let mut inlet = Inlet::default();
        inlet.install(port.clone(), root, None).expect("installed");

        inlet.steer("before".into()).expect("sent");
        let (request, withdrawal) = change("1");
        inlet.change(request, withdrawal.clone()).expect("queued");
        assert!(
            inlet.change(request, withdrawal).is_err(),
            "a number is not reused"
        );
        inlet.steer("after".into()).expect("held");
        assert_eq!(port.queued(root).unwrap(), ["before"]);
        assert_eq!(inlet.queued(), ["before", "after"]);
        assert!(matches!(inlet.pending(), Some(Order::Change(id, _)) if id == request));

        assert_eq!(inlet.recall().unwrap(), ["before", "after"]);
        assert!(
            inlet.pending().is_some(),
            "a recall leaves folder changes queued"
        );

        inlet.steer("again".into()).expect("held");
        inlet.advance(change("2").0, None).expect("not the head");
        assert!(inlet.pending().is_some(), "only the change made is retired");
        inlet.advance(request, None).expect("advanced");
        assert!(inlet.pending().is_none());
        assert_eq!(port.queued(root).unwrap(), ["again"]);

        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn a_rewind_waits_for_nothing_ahead_and_no_message_is_sent_until_it_is_answered() {
        let run_dir = ral_core::own::OwnDir::for_test("inlet-rewind").expect("run directory");
        let host = scripted_host(&run_dir, Script::new());
        let (port, root) = (host.port(), host.children()[0]);
        let mut inlet = Inlet::default();
        assert!(inlet.rewind(1).is_err(), "nothing is rewound while booting");
        inlet.install(port.clone(), root, None).expect("installed");

        inlet.steer("ahead".into()).expect("sent");
        assert!(
            inlet.rewind(1).is_err(),
            "a message ahead would run only to be cut"
        );
        assert_eq!(inlet.recall().unwrap(), ["ahead"]);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !port.row(root).is_some_and(|row| row.waiting_for_input) {
            assert!(std::time::Instant::now() < deadline, "the root rests");
            std::thread::yield_now();
        }
        inlet.rewind(1).expect("queued");
        inlet
            .post_rewind()
            .expect("posted")
            .expect("a rewind heads the queue");
        assert_eq!(
            inlet.queued(),
            Vec::<String>::new(),
            "the command is no message to edit, taken up or not"
        );
        assert_eq!(inlet.steer("after".into()), Err(REWINDING.into()));
        assert_eq!(inlet.queued(), Vec::<String>::new());
        assert!(
            matches!(inlet.pending(), Some(Order::Rewind(1))),
            "held until answered"
        );

        inlet.unrewound();
        assert!(inlet.pending().is_none());
        inlet.steer("after".into()).expect("sent");
        assert_eq!(port.recallable(root).unwrap(), ["after"]);

        assert_eq!(host.end(), Vec::<String>::new());
    }

    #[test]
    fn a_held_message_the_root_refuses_stays_held_for_the_window_to_restore() {
        let run_dir =
            ral_core::own::OwnDir::for_test("inlet-refused-forward").expect("run directory");
        let host = scripted_host(&run_dir, Script::new());
        let (port, root) = (host.port(), host.children()[0]);
        let mut inlet = Inlet::default();
        inlet.steer("held".into()).expect("held");
        assert_eq!(host.end(), Vec::<String>::new());
        assert_eq!(
            inlet.install(port, root, None),
            Err(refused_message(Refused::Ended))
        );
        assert_eq!(inlet.queued(), ["held"]);
    }

    #[test]
    fn a_note_goes_with_one_message_and_is_owed_again_if_that_message_is_recalled() {
        let mut preface = Preface::default();
        preface.renew(Some("A".into()));
        assert_eq!(preface.attach().as_deref(), Some("A"));
        assert_eq!(preface.attach(), None);
        preface.renew(Some("A".into()));
        assert_eq!(
            preface.attach(),
            None,
            "a sent note is not owed again for itself"
        );
        preface.recalled();
        assert_eq!(preface.attach().as_deref(), Some("A"));
        preface.renew(Some("B".into()));
        assert_eq!(preface.attach().as_deref(), Some("B"));
        preface.renew(None);
        preface.recalled();
        assert_eq!(preface.attach(), None);
    }

    #[test]
    fn a_live_inlet_routes_to_the_agent_until_it_ends() {
        let run_dir = ral_core::own::OwnDir::for_test("inlet-live").expect("run directory");
        let host = scripted_host(&run_dir, Script::new().then(Reply::text("done")));
        let (port, root) = (host.port(), host.children()[0]);

        let mut inlet = Inlet::default();
        inlet.install(port.clone(), root, None).expect("installed");
        inlet.steer("go".into()).expect("a live root accepts input");
        assert_eq!(port.queued(root).unwrap(), ["go"]);
        assert_eq!(inlet.queued(), ["go"]);
        assert_eq!(inlet.recall().unwrap(), ["go"]);
        assert_eq!(port.queued(root).unwrap(), Vec::<String>::new());

        assert_eq!(host.end(), Vec::<String>::new());
        assert_eq!(
            inlet.steer("late".into()),
            Err(refused_message(Refused::Ended))
        );
        assert_eq!(inlet.queued(), Vec::<String>::new());
        assert_eq!(
            inlet.recall(),
            Err(withdrawal_message(WithdrawalFailed::Ended(
                exarch::port::Ended(root)
            )))
        );
    }
}
