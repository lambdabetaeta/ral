//! The agent's cell: recorded facts and their pending payloads under one lock.

use super::barrier::{Activity, Barrier};
use super::post::Source;
use super::{AgentMessage, Lease, Read, Rewrite, ScheduleId, surface_notice};
use crate::failure::{RecordingFailure, notice};
use crate::provider::{Pick, Selected};
use crate::record::context::Context;
use crate::record::{
    AgentId, Cause, Commit, Control, ControlState, Emitter as Recorder, Group as RecordGroup,
    JobId, Mail, Memory, Model, NonEmpty, Post, PostId, Record, Schedules, SeedKind, Sender,
    Status, Unavailable, Verb,
};
use ral_core::authority::policy::GrantStack;
use ral_core::data::FOValue;
use ral_core::path::CwdPath;
use ral_core::process::{CancelCause, Scope, ScopeNode};
use ral_core::shell::runtime::DoneEvent;
use ral_core::sync::LockExt;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::ops::Range;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

mod decision;
mod guard;

pub(crate) use decision::stage;
use guard::Guard;

const PARK_POLL: Duration = Duration::from_millis(100);

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

pub(crate) enum Input {
    /// `preface` is the harness's, never the human's: only the model reads it.
    Human {
        text: String,
        preface: Option<String>,
    },
    Seed {
        kind: SeedKind,
        text: String,
    },
    Task(AgentMessage),
    Message(AgentMessage),
    Child {
        id: AgentId,
        name: Arc<str>,
        status: Status<FOValue>,
        elapsed: Duration,
    },
    Wakeup {
        booking: u64,
        text: String,
    },
    Surface {
        done: Option<DoneEvent>,
    },
}

pub enum Command {
    Read(Read),
    Rewrite(Rewrite),
    Model(Pick),
}

impl Command {
    fn verb(&self) -> Verb {
        match self {
            Self::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name,
            }) => Verb::New { name: name.clone() },
            Self::Read(Read::Hatch {
                memory: Memory::Mnemon,
                name,
            }) => Verb::Branch { name: name.clone() },
            Self::Read(Read::Context) => Verb::Context,
            Self::Read(Read::Resources) => Verb::Resources,
            Self::Rewrite(Rewrite::Clear) => Verb::Clear,
            Self::Rewrite(Rewrite::Evict) => Verb::Evict,
            Self::Rewrite(Rewrite::Rewind(turn)) => Verb::Rewind(*turn),
            Self::Rewrite(Rewrite::Close) => Verb::Close,
            Self::Model(_) => Verb::Model,
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(read) => fmt::Display::fmt(read, f),
            Self::Rewrite(rewrite) => fmt::Display::fmt(rewrite, f),
            Self::Model(pick) => write!(f, "/model {}", pick.choice.model),
        }
    }
}

pub(crate) enum Queued {
    Input(Input),
    Command(Command),
}

#[allow(
    clippy::large_enum_variant,
    reason = "the queue carries post payloads inline"
)]
enum Item {
    Posted(PostId, Queued),
    Lent(PostId, Source),
    Join(AgentId),
}

pub(crate) enum Unit {
    /// A run of human posts under its head's preface, or one other input, as posted.
    Input(NonEmpty<(PostId, Input)>),
    Command(PostId, Command),
    /// A helper's thread has ended: join it.
    Join(AgentId),
}

/// Lent items, exclusively borrowed from the mailbox.
pub(crate) struct Hand<'a> {
    mailbox: &'a mut AgentMailbox,
    units: VecDeque<Unit>,
}

pub(crate) enum Then {
    Nothing,
    /// `JobOpened` iff no job is open.
    Job,
    Model(Selected),
}

/// Dropping the owner's end ends the home.
pub(crate) struct AgentMailbox(AgentAddress);

/// Identity and the one way to address an agent; retaining it never retains the owner.
#[derive(Clone)]
pub struct AgentAddress(Arc<Shared>);

pub(crate) struct AgentIdentity {
    pub(crate) id: AgentId,
    pub(crate) name: Arc<str>,
    pub(crate) started: Instant,
    pub(crate) parent: Option<AgentAddress>,
    pub(crate) fuel: u32,
    pub(crate) home: ScopeNode,
    pub(crate) admission: Admission,
    pub(crate) returns: bool,
    pub(crate) journal: Recorder,
    pub(crate) barrier: Arc<Barrier>,
}

#[derive(Clone)]
pub(crate) struct WeakAgentAddress(Weak<Shared>);

struct Shared {
    id: AgentId,
    name: Arc<str>,
    started: Instant,
    parent: Option<AgentAddress>,
    fuel: u32,
    home: ScopeNode,
    root: (AgentId, ScopeNode),
    admission: Admission,
    returns: bool,
    journal: Recorder,
    barrier: Arc<Barrier>,
    // A panic can leave the fold disagreeing with the journal: keep poison.
    cell: Mutex<Cell>,
    signal: Condvar,
    #[cfg(test)]
    notifications: AtomicUsize,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent loop observations and stop/release marks, not a shared phase"
)]
struct Cell {
    control: ControlState,
    queue: VecDeque<Item>,
    generation: u64,
    stopped: bool,
    released: bool,
    /// Held from taking up an item until the owner asks for the next.
    activity: Option<Activity>,
    since: Instant,
    /// The exchange of an input in hand, held as `activity` is.
    exchange: Option<ScopeNode>,
    waiting_for_input: bool,
    busy: bool,
    last_exchange: Option<Instant>,
    rung: BTreeMap<String, ScheduleId>,
    rebind: Option<RebindRequest>,
}

/// A capability borrowed only inside a transaction's closure.
pub(crate) struct Txn<'a> {
    shared: &'a Arc<Shared>,
    cell: &'a mut Cell,
}

pub(crate) struct View<'a> {
    shared: &'a Shared,
    cell: &'a Cell,
}

impl View<'_> {
    pub(crate) fn mail(&self) -> &Mail {
        self.cell.control.mail()
    }
    pub(crate) fn schedules(&self) -> &Schedules {
        self.cell.control.schedules()
    }
    pub(crate) fn model(&self) -> &Model {
        self.cell.control.model()
    }
    pub(crate) fn generation(&self) -> u64 {
        self.cell.generation
    }
    pub(crate) fn is_live(&self) -> bool {
        self.shared.writable().is_ok()
    }
    pub(crate) fn owes(&self) -> bool {
        self.mail().owes()
    }
    pub(crate) fn working(&self) -> bool {
        self.owes() || self.mail().job().is_some()
    }
    pub(crate) fn reply_pending(&self) -> bool {
        self.owes() || (self.report().is_none() && self.mail().job().is_some())
    }
    pub(crate) fn waiting_for_input(&self) -> bool {
        self.cell.waiting_for_input
    }
    pub(crate) fn busy(&self) -> bool {
        self.cell.busy
    }
    pub(crate) fn rest_since(&self) -> Option<Instant> {
        self.mail().job().is_none().then_some(self.cell.since)
    }
    pub(crate) fn last_exchange(&self) -> Option<Instant> {
        self.cell.last_exchange
    }
    pub(crate) fn selected(&self) -> &Selected {
        self.model().selected()
    }
    pub(crate) fn report(&self) -> Option<&Status<FOValue>> {
        self.status_at().map(|(_, status)| status)
    }
    pub(crate) fn status_at(&self) -> Option<(u64, &Status<FOValue>)> {
        self.mail().status().map(|(line, status)| (*line, status))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebindMode {
    /// Refuse while a worker or helper runs.
    SpareBusy,
    /// Dismiss every helper, and end the old engine's workers with it.
    DismissAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebindOutcome {
    /// The new engine is in place, and every prior helper and outgoing engine
    /// retirement was certified.
    Rebound,
    /// Nothing changed: these workers and helpers still run.
    Busy { workers: Vec<String> },
    /// Nothing changed, and the root lives on.
    Failed(String),
    /// The session log refused the new system prompt: nothing was rebound,
    /// and the root ends, as on any log failure.
    LogRefused(String),
    /// Something the root ran could not be certified stopped, so it has
    /// ended unrebound.
    Ended { teardown_failures: Vec<String> },
}

pub(crate) struct RebindRequest {
    pub grants: GrantStack,
    pub cwd: Option<CwdPath>,
    /// The new system template, unrendered; `None` keeps the launch's.
    pub system: Option<String>,
    pub mode: RebindMode,
    pub reply: std::sync::mpsc::SyncSender<RebindOutcome>,
}

pub(crate) enum Next<'a> {
    /// A lent input and the exchange it would open.
    Take {
        hand: Hand<'a>,
        exchange: Lease,
    },
    /// A lent command or join.
    Hand(Hand<'a>),
    Rung,
    Settled {
        stopped: bool,
        owes: bool,
    },
    Ended,
    Rebind(RebindRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Free,
    Gated,
    Parent { idle: Duration },
}

/// A gated root's release, as revoking it found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// An unused release was withdrawn: no job opened on it.
    Revoked,
    /// No release was pending; nothing changed.
    Shut,
    /// An input that may open a job is in hand, or a job is open; nothing changed.
    Busy,
}

/// The agent's life has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended(pub AgentId);

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "agent {} has ended", self.0)
    }
}

impl std::error::Error for Ended {}

#[derive(Debug)]
pub enum Refused {
    Ended,
    Resting,
    SelfTarget,
    Failed(Unavailable),
    /// Committed and queued, but stable storage failed; it may already have been read.
    Unsynced(Unavailable),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => f.write_str("the agent has ended; nothing was queued"),
            Self::Resting => f.write_str("the agent is resting; nothing was queued"),
            Self::SelfTarget => f.write_str("an agent cannot message itself; nothing was queued"),
            Self::Failed(why) => write!(f, "no successful queue decision: {why}"),
            Self::Unsynced(why) => write!(
                f,
                "queued and possibly already read, but not synced: {why}; do not automatically resend; inspect or resume the run first"
            ),
        }
    }
}

impl std::error::Error for Refused {}

impl From<Unavailable> for Refused {
    fn from(why: Unavailable) -> Self {
        match why {
            Unavailable::Ended => Self::Ended,
            failure @ Unavailable::Failed(_) => Self::Failed(failure),
        }
    }
}

impl Queued {
    fn posted(&self) -> Post {
        let (sender, text) = match self {
            Self::Input(Input::Human { text, preface }) => (
                Sender::Human {
                    preface: preface.clone(),
                },
                text.clone(),
            ),
            Self::Input(Input::Seed { kind, text }) => (Sender::Seed(*kind), text.clone()),
            Self::Input(Input::Task(message)) => {
                (Sender::Agent { from: message.from }, message.text.clone())
            }
            Self::Input(Input::Message(message)) => {
                (Sender::Agent { from: message.from }, message.render())
            }
            Self::Input(Input::Child {
                id,
                name,
                status,
                elapsed,
            }) => (
                Sender::Report { child: *id },
                notice(name, status, *elapsed),
            ),
            Self::Input(Input::Wakeup { booking, text }) => {
                (Sender::Wakeup { booking: *booking }, text.clone())
            }
            Self::Input(Input::Surface { done }) => {
                (Sender::Surface, surface_notice(done.as_ref()))
            }
            Self::Command(command) => (Sender::Command(command.verb()), command.to_string()),
        };
        Post { sender, text }
    }

    fn source(&self) -> Source {
        match self {
            Self::Input(Input::Human { .. } | Input::Seed { .. }) => Source::User,
            Self::Input(Input::Task(_) | Input::Message(_)) => Source::Message,
            Self::Input(Input::Child { .. }) => Source::Agent,
            Self::Input(Input::Wakeup { .. }) => Source::Schedule,
            Self::Input(Input::Surface { .. }) => Source::Surface,
            Self::Command(Command::Read(_)) => Source::Read,
            Self::Command(Command::Rewrite(_)) => Source::Rewrite,
            Self::Command(Command::Model(_)) => Source::Model,
        }
    }
}

impl Cell {
    fn admitted(&self, item: &Item, admission: Admission) -> bool {
        let Item::Posted(id, queued) = item else {
            return true;
        };
        let mail = self.control.mail();
        if mail.job().is_some() {
            return true;
        }
        match queued {
            Queued::Command(_) | Queued::Input(Input::Child { .. } | Input::Seed { .. }) => true,
            Queued::Input(input) => match admission {
                Admission::Free => true,
                Admission::Gated => self.released,
                Admission::Parent { .. } => {
                    matches!(input, Input::Human { .. })
                        || mail.by_parent(mail.post(*id).expect("queued post is pending"))
                }
            },
        }
    }

    fn next_index(&self, admission: Admission) -> Option<usize> {
        self.queue
            .iter()
            .position(|item| !matches!(item, Item::Lent(..)) && self.admitted(item, admission))
    }

    fn schedules_pending(&self, returns: bool) -> bool {
        let mail = self.control.mail();
        returns
            && (mail.parent().is_some() || mail.answering())
            && !self.control.schedules().is_empty()
    }

    fn enqueue(&mut self, id: PostId, item: Queued) {
        self.queue.push_back(Item::Posted(id, item));
        self.waiting_for_input = false;
        self.assert_queue();
    }

    fn prune(&mut self) {
        let mail = self.control.mail();
        self.queue
            .retain(|item| item.post().is_none_or(|id| mail.post(id).is_some()));
        self.assert_queue();
    }

    fn assert_queue(&self) {
        debug_assert!(
            self.queue.iter().filter_map(Item::post).eq(self
                .control
                .mail()
                .pending()
                .map(|(id, _)| id))
        );
    }

    fn exchange_cancelled(&self) -> bool {
        self.exchange
            .as_ref()
            .is_some_and(|exchange| exchange.is_cancelled())
    }

    fn groups(&self, indices: Range<usize>) -> impl Iterator<Item = Group<usize>> {
        runs(indices.map(|index| self.queue[index].part(index)))
    }

    #[allow(
        clippy::needless_collect,
        reason = "finish reading slot groups before changing them"
    )]
    fn lend_prefix(&mut self) -> VecDeque<Unit> {
        if self.exchange_cancelled() {
            return VecDeque::new();
        }
        let end = self
            .queue
            .iter()
            .position(|slot| matches!(slot, Item::Posted(_, Queued::Command(Command::Rewrite(_)))))
            .unwrap_or(self.queue.len());
        let groups: Vec<_> = self.groups(0..end).collect();
        groups.into_iter().map(|group| self.lend(group)).collect()
    }

    fn lend(&mut self, group: Group<usize>) -> Unit {
        match group {
            Group::Run(run) => {
                let mut input = |index| match self.lend_post(index) {
                    (id, Queued::Input(input)) => (id, input),
                    _ => unreachable!("a human run contains only inputs"),
                };
                let first = input(run.first);
                let rest = run.rest.into_iter().map(input).collect();
                Unit::Input(NonEmpty { first, rest })
            }
            Group::One(index) => {
                if let Item::Join(id) = self.queue[index] {
                    return Unit::Join(id);
                }
                match self.lend_post(index) {
                    (id, Queued::Input(input)) => Unit::Input(NonEmpty::one((id, input))),
                    (id, Queued::Command(command)) => Unit::Command(id, command),
                }
            }
        }
    }

    fn lend_post(&mut self, index: usize) -> (PostId, Queued) {
        let slot = &mut self.queue[index];
        let (id, source) = (
            slot.post().expect("a join is not lent as a post"),
            slot.source(),
        );
        match std::mem::replace(slot, Item::Lent(id, source)) {
            Item::Posted(_, queued) => (id, queued),
            Item::Join(_) | Item::Lent(..) => unreachable!("only a posted slot can be lent"),
        }
    }
}

/// An aside (a `Join`) neither joins nor breaks a run. A preface opens a run.
enum Part<T> {
    Human { item: T, prefaced: bool },
    Post(T),
    Aside(T),
}

enum Group<T> {
    Run(NonEmpty<T>),
    One(T),
}

fn runs<T>(parts: impl Iterator<Item = Part<T>>) -> impl Iterator<Item = Group<T>> {
    let mut parts = parts.peekable();
    let mut asides = VecDeque::new();
    std::iter::from_fn(move || {
        if let Some(item) = asides.pop_front() {
            return Some(Group::One(item));
        }
        let first = match parts.next()? {
            Part::Human { item, .. } => item,
            Part::Post(item) | Part::Aside(item) => return Some(Group::One(item)),
        };
        let mut rest = Vec::new();
        while let Some(part) = parts.next_if(|part| {
            matches!(
                part,
                Part::Human {
                    prefaced: false,
                    ..
                } | Part::Aside(_)
            )
        }) {
            match part {
                Part::Human { item, .. } => rest.push(item),
                Part::Aside(item) => asides.push_back(item),
                Part::Post(_) => unreachable!("only humans and asides continue a run"),
            }
        }
        Some(Group::Run(NonEmpty { first, rest }))
    })
}

fn joined(run: &NonEmpty<(PostId, &Post)>) -> String {
    run.iter()
        .map(|(_, post)| post.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn post_part(item @ (_, post): (PostId, &Post)) -> Part<(PostId, &Post)> {
    if let Sender::Human { preface } = &post.sender {
        Part::Human {
            item,
            prefaced: preface.is_some(),
        }
    } else {
        Part::Post(item)
    }
}

fn pending(mail: &Mail) -> impl Iterator<Item = Group<(PostId, &Post)>> {
    runs(mail.pending().map(post_part))
}

/// `pending` less the posts a `Hand` holds: those are in hand, not queued.
fn queued(cell: &Cell) -> impl Iterator<Item = Group<(PostId, &Post)>> {
    let mail = cell.control.mail();
    runs(
        cell.queue
            .iter()
            .filter_map(|item| match item {
                Item::Posted(id, _) => mail.post(*id).map(|post| (*id, post)),
                Item::Lent(..) | Item::Join(_) => None,
            })
            .map(post_part),
    )
}

impl Item {
    fn part(&self, index: usize) -> Part<usize> {
        match self {
            Self::Posted(_, Queued::Input(Input::Human { preface, .. })) => Part::Human {
                item: index,
                prefaced: preface.is_some(),
            },
            Self::Posted(..) => Part::Post(index),
            Self::Join(_) => Part::Aside(index),
            Self::Lent(..) => unreachable!("the owner holds no hand when lending"),
        }
    }

    fn post(&self) -> Option<PostId> {
        match self {
            Self::Posted(id, _) | Self::Lent(id, _) => Some(*id),
            Self::Join(_) => None,
        }
    }

    fn source(&self) -> Source {
        match self {
            Self::Posted(_, queued) => queued.source(),
            Self::Lent(_, source) => *source,
            Self::Join(_) => Source::Agent,
        }
    }
}

impl Txn<'_> {
    pub(crate) fn mail(&self) -> &Mail {
        self.cell.control.mail()
    }
    pub(crate) fn schedules(&self) -> &Schedules {
        self.cell.control.schedules()
    }
    pub(crate) fn model(&self) -> &Model {
        self.cell.control.model()
    }
    pub(crate) fn generation(&self) -> u64 {
        self.cell.generation
    }
    pub(crate) fn is_live(&self) -> bool {
        self.shared.writable().is_ok()
    }
    fn post_with(&mut self, item: Queued, tail: Vec<Record>) -> Result<(PostId, u64), Unavailable> {
        self.shared.writable()?;
        let commit = self.shared.journal.commit_to(
            &mut self.cell.control,
            NonEmpty::one(Control::Posted(item.posted())),
            tail,
        )?;
        let id = PostId::of(&commit);
        self.cell.enqueue(id, item);
        Ok((id, commit.number()))
    }

    /// Every non-post write removes exactly the payloads its line withdrew or took.
    pub(crate) fn commit(
        &mut self,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
    ) -> Result<Commit, Unavailable> {
        self.commit_prepared(line, tail, None)
    }

    fn commit_prepared(
        &mut self,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
        context: Option<&Context>,
    ) -> Result<Commit, Unavailable> {
        assert!(
            !line
                .iter()
                .any(|record| matches!(record, Control::Posted(_))),
            "only post may append Posted with its payload"
        );
        self.shared.writable()?;
        let journal = &self.shared.journal;
        let commit = if let Some(context) = context {
            let groups = NonEmpty::one(RecordGroup::Steps {
                agent: self.shared.id,
                state: &mut self.cell.control,
                records: NonEmpty {
                    first: Record::Control(line.first),
                    rest: line
                        .rest
                        .into_iter()
                        .map(Record::Control)
                        .chain(tail)
                        .collect(),
                },
            });
            journal
                .run()
                .commit_with_context(groups, None, (self.shared.id, context))?
                .pop()
                .expect("one local slice")
                .0
        } else {
            journal.commit_to(&mut self.cell.control, line, tail)?
        };
        self.cell.prune();
        Ok(commit)
    }

    fn append_line(&mut self, line: NonEmpty<Control>) -> Result<(), Unavailable> {
        drop(self.commit(line, Vec::new())?);
        Ok(())
    }

    pub(crate) fn fire(
        &mut self,
        label: &str,
        booking: u64,
        now: u64,
        next: Option<u64>,
        text: String,
    ) -> Result<bool, Unavailable> {
        self.shared.writable()?;
        if self.schedules().booked(label) != Some(booking)
            || self
                .schedules()
                .get(label)
                .is_none_or(|schedule| schedule.next_unix_ms > now)
        {
            return Ok(false);
        }
        let (_, records) = crate::record::judge::fire(
            self.shared.id,
            &self.cell.control,
            label,
            next,
            text.clone(),
        )
        .expect("the fire rechecked its booking")
        .first;
        let posted = records
            .iter()
            .any(|record| matches!(record, Record::Control(Control::Posted(_))));
        let mut commits = self.shared.journal.run().commit_with_at(
            NonEmpty::one(RecordGroup::Steps {
                agent: self.shared.id,
                state: &mut self.cell.control,
                records,
            }),
            now,
        )?;
        let (commit, _) = commits.pop().expect("a fire has one participant");
        if posted {
            self.cell.enqueue(
                PostId::of(&commit),
                Queued::Input(Input::Wakeup { booking, text }),
            );
        }
        Ok(true)
    }

    pub(crate) fn rung(&mut self) -> BTreeMap<String, ScheduleId> {
        std::mem::take(&mut self.cell.rung)
    }

    pub(crate) fn narrow(&mut self, model: &str, limit: u64) -> Result<bool, Unavailable> {
        if !self.model().narrows(model, limit) {
            return Ok(false);
        }
        self.append_line(NonEmpty::one(Control::WindowNarrowed {
            model: model.to_string(),
            context_window: limit,
        }))?;
        Ok(true)
    }

    fn recall(&mut self) -> Result<(Vec<String>, Option<u64>), Unavailable> {
        let runs: Vec<_> = pending(self.mail())
            .filter_map(|group| match group {
                Group::Run(run) => Some(run),
                Group::One(_) => None,
            })
            .collect();
        let texts = runs.iter().map(joined).collect();
        let line = NonEmpty::collect(runs.iter().flatten().map(|(id, _)| *id))
            .map(|posts| self.commit(NonEmpty::one(Control::Withdrawn { posts }), Vec::new()))
            .transpose()?
            .map(|commit| commit.number());
        Ok((texts, line))
    }

    /// Whether `job`, or whichever job is open when `None`, can be stopped.
    pub(crate) fn stoppable(&self, job: Option<JobId>) -> bool {
        self.is_live()
            && self
                .mail()
                .job()
                .is_some_and(|open| job.is_none_or(|job| job == open))
    }

    pub(crate) fn interrupt(&mut self) {
        self.cell.stopped = true;
        if let Some(exchange) = &self.cell.exchange {
            exchange.cancel(CancelCause::Interrupted);
        }
    }

    fn stop(&mut self, job: Option<JobId>) -> bool {
        let stopped = self.stoppable(job);
        if stopped {
            self.interrupt();
        }
        stopped
    }
}

impl Unit {
    /// A lent unit's posts, which leave the mail together; none once it no longer holds them.
    fn lent_posts(&self, mail: &Mail) -> Option<NonEmpty<PostId>> {
        let posts = match self {
            Self::Input(inputs) => NonEmpty {
                first: inputs.first.0,
                rest: inputs.rest.iter().map(|(id, _)| *id).collect(),
            },
            Self::Command(id, _) => NonEmpty::one(*id),
            Self::Join(_) => return None,
        };
        mail.post(posts.first).is_some().then_some(posts)
    }
}

impl Hand<'_> {
    pub(crate) fn address(&self) -> &AgentAddress {
        self.mailbox.address()
    }

    pub(crate) fn front(&self) -> Option<&Unit> {
        self.units.front()
    }

    /// Commit the front post or human run and what it becomes.
    pub(crate) fn take(
        &mut self,
        then: Then,
        tail: Vec<Record>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.take_prepared(then, tail, None)
    }

    pub(crate) fn take_with_context(
        &mut self,
        context: &Context,
        then: Then,
        tail: Vec<Record>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.take_prepared(then, tail, Some(context))
    }

    fn take_prepared(
        &mut self,
        then: Then,
        tail: Vec<Record>,
        context: Option<&Context>,
    ) -> Result<Option<(Commit, Unit)>, Unavailable> {
        self.decide(|units, txn| {
            let Some(unit) = units.front() else {
                return Ok(None);
            };
            let Some(posts) = unit.lent_posts(txn.mail()) else {
                drop(units.pop_front());
                return Ok(None);
            };
            let taken = Control::Taken { posts };
            let job = matches!(then, Then::Job);
            let opens = job && txn.mail().job().is_none();
            let line = match then {
                Then::Job if opens => NonEmpty {
                    first: Control::JobOpened,
                    rest: vec![taken],
                },
                Then::Model(selected) => NonEmpty {
                    first: taken,
                    rest: vec![Control::ModelChanged { selected }],
                },
                Then::Nothing | Then::Job => NonEmpty::one(taken),
            };
            let commit = txn.commit_prepared(line, tail, context)?;
            if opens {
                txn.cell.stopped = false;
                txn.cell.released = false;
            }
            if job {
                txn.cell.last_exchange = Some(Instant::now());
            }
            Ok(Some((
                commit,
                units.pop_front().expect("the taken unit is at the front"),
            )))
        })
    }

    pub(crate) fn take_steering(
        &mut self,
        context: &Context,
        prepare: impl FnMut(&Unit) -> Vec<Record>,
    ) -> Result<Option<Commit>, Unavailable> {
        let prepared: Vec<_> = self
            .units
            .iter()
            .take_while(|unit| matches!(unit, Unit::Input(_)))
            .map(prepare)
            .collect();
        self.decide(|units, txn| {
            let count = prepared.len();
            let mut posts = Vec::new();
            let mut tail = Vec::new();
            for (unit, records) in units.iter().zip(prepared) {
                if let Some(unit_posts) = unit.lent_posts(txn.mail()) {
                    posts.extend(unit_posts);
                    tail.extend(records);
                }
            }
            let commit = NonEmpty::collect(posts)
                .map(|posts| {
                    txn.commit_prepared(
                        NonEmpty::one(Control::Taken { posts }),
                        tail,
                        Some(context),
                    )
                })
                .transpose()?;
            drop(units.drain(..count));
            Ok(commit)
        })
    }

    /// Pops a front `Join` and removes its slot.
    pub(crate) fn join(&mut self) -> Result<Option<AgentId>, Unavailable> {
        self.decide(|units, txn| {
            let Some(Unit::Join(id)) = units.front() else {
                return Ok(None);
            };
            let id = *id;
            let index = txn
                .cell
                .queue
                .iter()
                .position(|item| matches!(item, Item::Join(slot) if *slot == id))
                .expect("a lent join keeps its slot");
            drop(txn.cell.queue.remove(index));
            drop(units.pop_front());
            Ok(Some(id))
        })
    }

    fn decide<T>(
        &mut self,
        decide: impl FnOnce(&mut VecDeque<Unit>, &mut Txn<'_>) -> Result<Option<T>, Unavailable>,
    ) -> Result<Option<T>, Unavailable> {
        self.mailbox.try_transact(|txn| {
            txn.shared.journal.check_available()?;
            if !txn.is_live() || txn.cell.exchange_cancelled() {
                Self::release(&mut self.units, txn.cell);
                return Ok(None);
            }
            decide(&mut self.units, txn)
        })
    }

    fn release(units: &mut VecDeque<Unit>, cell: &mut Cell) {
        let mut payloads = BTreeMap::new();
        for unit in units.drain(..) {
            match unit {
                Unit::Input(inputs) => payloads.extend(
                    inputs
                        .into_iter()
                        .map(|(id, input)| (id, Queued::Input(input))),
                ),
                Unit::Command(id, command) => {
                    drop(payloads.insert(id, Queued::Command(command)));
                }
                Unit::Join(_) => {}
            }
        }
        for slot in &mut cell.queue {
            if let Item::Lent(id, _) = slot
                && let Some(payload) = payloads.remove(id)
            {
                *slot = Item::Posted(*id, payload);
            }
        }
        if cell.control.mail().job().is_none() {
            cell.exchange = None;
        }
    }
}

impl Drop for Hand<'_> {
    fn drop(&mut self) {
        if let Ok(mut cell) = Guard::lock(&self.mailbox.address().0) {
            Self::release(&mut self.units, &mut cell);
        }
    }
}

impl Shared {
    fn writable(&self) -> Result<(), Unavailable> {
        self.journal.writable(&self.home)
    }

    fn poison_cause(&self) -> Cause {
        Cause::Recording(RecordingFailure::CellPoisoned(self.id.get().into()))
    }

    fn seal_poison(&self) {
        self.journal
            .run()
            .seal_root(self.root.0, self.poison_cause());
    }

    fn cancel_poison(&self) {
        self.root.1.cancel(CancelCause::Cancelled);
        self.journal.run().wake_tree(self.root.0);
        self.notify();
    }

    fn poisoned(&self) -> Unavailable {
        self.seal_poison();
        self.cancel_poison();
        self.journal
            .check_available()
            .err()
            .unwrap_or(Unavailable::Ended)
    }

    fn notify(&self) {
        #[cfg(test)]
        self.notifications.fetch_add(1, Ordering::Relaxed);
        self.signal.notify_all();
    }
}

impl AgentMailbox {
    pub(crate) fn new(
        identity: AgentIdentity,
        control: ControlState,
        initial: Option<(PostId, Input)>,
    ) -> Self {
        let AgentIdentity {
            id,
            name,
            started,
            parent,
            fuel,
            home,
            admission,
            returns,
            journal,
            barrier,
        } = identity;
        let root = parent
            .as_ref()
            .map_or_else(|| (id, home.clone()), |parent| parent.0.root.clone());
        assert!(
            control.mail().job().is_none(),
            "a mailbox starts without an open job"
        );
        assert!(
            control
                .mail()
                .pending()
                .map(|(id, _)| id)
                .eq(initial.iter().map(|(id, _)| *id)),
            "initial input must fill the pending slot"
        );
        let waiting_for_input = initial.is_none() && control.schedules().is_empty();
        let cell = Cell {
            control,
            queue: initial
                .into_iter()
                .map(|(id, input)| Item::Posted(id, Queued::Input(input)))
                .collect(),
            generation: 0,
            stopped: false,
            released: false,
            activity: None,
            since: Instant::now(),
            exchange: None,
            waiting_for_input,
            busy: false,
            last_exchange: None,
            rung: BTreeMap::new(),
            rebind: None,
        };
        Self(AgentAddress(Arc::new(Shared {
            id,
            name,
            started,
            parent,
            fuel,
            home,
            root,
            admission,
            returns,
            journal,
            barrier,
            cell: Mutex::new(cell),
            signal: Condvar::new(),
            #[cfg(test)]
            notifications: AtomicUsize::new(0),
        })))
    }

    pub(crate) fn address(&self) -> &AgentAddress {
        &self.0
    }
    #[cfg(test)]
    pub(crate) fn home(&self) -> Scope {
        self.address().home().clone()
    }
    #[cfg(test)]
    pub(crate) fn transact<T>(&self, f: impl FnOnce(&mut Txn<'_>) -> T) -> Result<T, Unavailable> {
        self.address().transact(f)
    }
    /// Merges a poisoned cell and a failed operation into one error.
    pub(crate) fn try_transact<T>(
        &self,
        f: impl FnOnce(&mut Txn<'_>) -> Result<T, Unavailable>,
    ) -> Result<T, Unavailable> {
        self.address().try_transact(f)
    }

    pub(crate) fn next_with(
        &mut self,
        owing: bool,
        resolve: impl Fn(AgentId) -> Option<AgentAddress>,
    ) -> Next<'_> {
        let address = self.address().clone();
        let shared = &address.0;
        let Ok(mut cell) = Guard::lock(shared) else {
            return Next::Ended;
        };
        cell.activity = None;
        cell.exchange = None;
        loop {
            if shared.writable().is_err() {
                cell.rebind = None;
                return Next::Ended;
            }
            if let Some(req) = cell.rebind.take() {
                return Next::Rebind(req);
            }
            cell.busy = owing;
            let index = cell.next_index(shared.admission);
            let seed = index.is_some_and(|index| {
                matches!(
                    &cell.queue[index],
                    Item::Posted(_, Queued::Input(Input::Seed { .. }))
                )
            });
            let rung = !cell.rung.is_empty();
            if let Some(index) = index.filter(|_| seed || !rung)
                && let Some(activity) = shared.barrier.lease()
            {
                let lent = shared.journal.admit(&shared.home).map(|()| {
                    let group = cell
                        .groups(index..cell.queue.len())
                        .next()
                        .expect("the ready slot opens a unit");
                    let unit = cell.lend(group);
                    let exchange =
                        matches!(unit, Unit::Input(_)).then(|| Lease::under(&shared.home));
                    cell.exchange = exchange.as_ref().map(Lease::node);
                    cell.waiting_for_input = false;
                    cell.activity = Some(activity);
                    (unit, exchange)
                });
                drop(cell);
                let Ok((unit, exchange)) = lent else {
                    return Next::Ended;
                };
                let hand = Hand {
                    mailbox: self,
                    units: VecDeque::from([unit]),
                };
                return match exchange {
                    Some(exchange) => Next::Take { hand, exchange },
                    None => Next::Hand(hand),
                };
            }
            if rung {
                return Next::Rung;
            }
            let held = index.is_some();
            let wait = match (cell.control.mail().job(), shared.admission) {
                (Some(job), _) if !held && !owing && !cell.schedules_pending(shared.returns) => {
                    let stopped = cell.stopped;
                    let mut txn = Txn {
                        shared,
                        cell: &mut cell,
                    };
                    if txn
                        .append_line(NonEmpty::one(Control::JobSettled { job, stopped }))
                        .is_err()
                    {
                        return Next::Ended;
                    }
                    txn.cell.since = Instant::now();
                    txn.cell.waiting_for_input = false;
                    return Next::Settled {
                        stopped,
                        owes: txn.mail().owes(),
                    };
                }
                (None, Admission::Parent { idle })
                    if !owing && !held && cell.control.schedules().is_empty() =>
                {
                    let remaining = idle.saturating_sub(cell.since.elapsed());
                    if remaining.is_zero() {
                        drop(cell);
                        if !matches!(address.close_idle(owing, idle, &resolve), Ok(false)) {
                            return Next::Ended;
                        }
                        let Ok(again) = Guard::lock(shared) else {
                            return Next::Ended;
                        };
                        cell = again;
                        continue;
                    }
                    PARK_POLL.min(remaining)
                }
                _ => PARK_POLL,
            };
            if !shared.journal.is_synced() {
                drop(cell);
                if shared.journal.sync().is_err() {
                    return Next::Ended;
                }
                let Ok(again) = Guard::lock(shared) else {
                    return Next::Ended;
                };
                cell = again;
                continue;
            }
            cell.waiting_for_input = !held && !owing && !cell.schedules_pending(shared.returns);
            if cell.wait(wait).is_err() {
                return Next::Ended;
            }
        }
    }

    pub(crate) fn drain(&mut self) -> Hand<'_> {
        let units = self
            .try_transact(|txn| {
                txn.shared.journal.admit(&txn.shared.home)?;
                Ok(txn.cell.lend_prefix())
            })
            .unwrap_or_default();
        Hand {
            mailbox: self,
            units,
        }
    }

    /// Commits `[Withdrawn { pending surfaces }?] + tail` and advances the
    /// generation; `None` once the agent has ended.
    pub(crate) fn fence(
        &self,
        tail: NonEmpty<Record>,
    ) -> Result<Option<(Commit, u64)>, Unavailable> {
        self.try_transact(|txn| {
            if !txn.is_live() {
                return Ok(None);
            }
            let surfaces = NonEmpty::collect(
                txn.mail()
                    .pending()
                    .filter_map(|(id, post)| matches!(post.sender, Sender::Surface).then_some(id)),
            );
            let commit = match surfaces {
                Some(posts) => txn.commit(
                    NonEmpty::one(Control::Withdrawn { posts }),
                    tail.into_iter().collect(),
                )?,
                None => txn.shared.journal.commit(tail)?,
            };
            txn.cell.generation += 1;
            Ok(Some((commit, txn.cell.generation)))
        })
    }

    pub(crate) fn has_input(&self) -> bool {
        self.address()
            .inspect(|view| {
                view.cell.queue.iter().any(|item| {
                    matches!(
                        item,
                        Item::Posted(
                            _,
                            Queued::Input(
                                Input::Human { .. }
                                    | Input::Seed { .. }
                                    | Input::Task(_)
                                    | Input::Message(_)
                                    | Input::Child { .. }
                            )
                        )
                    )
                })
            })
            .unwrap_or(false)
    }

    pub(crate) fn retire(&self) {
        let shared = &self.0.0;
        let entered = super::transaction::Entered::new(shared.id);
        let resources = {
            let mut cell = shared.cell.lock_ignore_poison();
            (
                cell.activity.take(),
                cell.exchange.take(),
                cell.rebind.take(),
                std::mem::take(&mut cell.queue),
                std::mem::take(&mut cell.rung),
            )
        };
        drop(entered);
        drop(resources);
        shared.notify();
    }
}

impl Drop for AgentMailbox {
    fn drop(&mut self) {
        self.retire();
    }
}

impl WeakAgentAddress {
    pub(crate) fn upgrade(&self) -> Option<AgentAddress> {
        self.0.upgrade().map(AgentAddress)
    }
}

impl AgentAddress {
    pub(crate) fn id(&self) -> AgentId {
        self.0.id
    }
    pub(crate) fn name(&self) -> &str {
        self.name_arc()
    }
    pub(crate) fn name_arc(&self) -> &Arc<str> {
        &self.0.name
    }
    pub(crate) fn started(&self) -> Instant {
        self.0.started
    }
    pub(crate) fn elapsed(&self) -> Duration {
        self.started().elapsed()
    }
    pub(crate) fn parent(&self) -> Option<&Self> {
        self.0.parent.as_ref()
    }
    pub(crate) fn fuel(&self) -> u32 {
        self.0.fuel
    }
    pub(crate) fn home(&self) -> &Scope {
        self.scope_node()
    }
    pub(crate) fn scope_node(&self) -> &ScopeNode {
        &self.0.home
    }
    pub(crate) fn root(&self) -> &Self {
        let mut here = self;
        while let Some(parent) = here.parent() {
            here = parent;
        }
        here
    }
    pub(crate) fn descendant(&self, target: &Self) -> Option<Self> {
        let mut above = target.parent();
        while let Some(node) = above {
            if node.id() == self.id() {
                return Some(target.clone());
            }
            above = node.parent();
        }
        None
    }

    /// Merges a poisoned cell and a failed operation into one error.
    pub(crate) fn try_transact<T>(
        &self,
        f: impl FnOnce(&mut Txn<'_>) -> Result<T, Unavailable>,
    ) -> Result<T, Unavailable> {
        self.transact(f)?
    }

    pub(crate) fn inspect<T>(&self, f: impl FnOnce(&View<'_>) -> T) -> Result<T, Unavailable> {
        let cell = Guard::lock(&self.0)?;
        Ok(f(&View {
            shared: &self.0,
            cell: &cell,
        }))
    }

    pub(crate) fn transact<T>(&self, f: impl FnOnce(&mut Txn<'_>) -> T) -> Result<T, Unavailable> {
        let mut cell = Guard::lock(&self.0)?;
        Ok(f(&mut Txn {
            shared: &self.0,
            cell: &mut cell,
        }))
    }

    pub(crate) fn rebind(
        &self,
        grants: GrantStack,
        cwd: Option<CwdPath>,
        system: Option<String>,
        mode: RebindMode,
    ) -> Result<RebindOutcome, Ended> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let req = RebindRequest {
            grants,
            cwd,
            system,
            mode,
            reply: tx,
        };
        let queued = self
            .transact(|txn| {
                if !txn.is_live() {
                    return false;
                }
                assert!(txn.cell.rebind.is_none(), "rebind request already pending");
                txn.cell.rebind = Some(req);
                true
            })
            .map_err(|_| Ended(self.id()))?;
        if queued {
            rx.recv().map_err(|_| Ended(self.id()))
        } else {
            Err(Ended(self.id()))
        }
    }

    pub(crate) fn wake(&self) {
        self.0.notify();
    }

    pub(crate) fn weak(&self) -> WeakAgentAddress {
        WeakAgentAddress(Arc::downgrade(&self.0))
    }

    pub(crate) fn ring(&self, label: String, id: ScheduleId) {
        let _ = self.transact(|txn| {
            if txn.is_live() {
                txn.cell
                    .rung
                    .entry(label)
                    .and_modify(|rung| {
                        if rung.get() < id.get() {
                            *rung = id;
                        }
                    })
                    .or_insert(id);
            }
        });
    }

    pub(crate) fn queue_join(&self, id: AgentId) {
        let _ = self.transact(|txn| {
            if txn.is_live() {
                txn.cell.queue.push_back(Item::Join(id));
                txn.cell.waiting_for_input = false;
            }
        });
    }

    fn queue_external(&self, item: Queued) -> Result<PostId, Refused> {
        let (post, line) = self.try_transact(|txn| txn.post_with(item, Vec::new()))?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::PostCommitted);
        self.0
            .journal
            .run()
            .sync_through(line)
            .map_err(Refused::Unsynced)?;
        Ok(post)
    }

    pub(crate) fn command(&self, command: Command) -> Result<PostId, Refused> {
        self.queue_external(Queued::Command(command))
    }

    /// Commits `[Posted] + tail` iff the agent is live and `generation` current.
    pub(crate) fn post_surface(&self, generation: u64, done: Option<DoneEvent>, tail: Vec<Record>) {
        let _ = self.try_transact(|txn| {
            if txn.is_live() && txn.generation() == generation {
                txn.post_with(Queued::Input(Input::Surface { done }), tail)?;
            }
            Ok(())
        });
    }

    pub(crate) fn steer(&self, text: String, preface: Option<String>) -> Result<PostId, Refused> {
        self.queue_external(Queued::Input(Input::Human { text, preface }))
    }

    pub(crate) fn ensure_synced(&self, line: u64) -> Result<(), Unavailable> {
        self.0.journal.run().ensure_synced(line)
    }

    pub(crate) fn queued(&self) -> Vec<String> {
        self.listed(true)
    }

    /// The human prompts `recall` would take back, joined as it joins them.
    pub(crate) fn recallable(&self) -> Vec<String> {
        self.listed(false)
    }

    fn listed(&self, commands: bool) -> Vec<String> {
        self.inspect(|view| {
            if !view.is_live() {
                return Vec::new();
            }
            // `recall` withdraws lent human runs too; `queued` shows only what waits.
            let groups: Vec<_> = if commands {
                queued(view.cell).collect()
            } else {
                pending(view.mail()).collect()
            };
            groups
                .into_iter()
                .filter_map(|group| match group {
                    Group::Run(run) => Some(joined(&run)),
                    Group::One((_, post)) => (commands
                        && matches!(post.sender, Sender::Command(_)))
                    .then(|| post.text.clone()),
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub(crate) fn recall(&self) -> Result<Vec<String>, Unavailable> {
        let (texts, line) = self.try_transact(|txn| match txn.shared.writable() {
            Ok(()) => txn.recall(),
            Err(Unavailable::Ended) => Ok((Vec::new(), None)),
            Err(failure) => Err(failure),
        })?;
        if let Some(line) = line {
            self.0.journal.run().sync_through(line)?;
        }
        Ok(texts)
    }

    pub(crate) fn stop_current(&self) -> bool {
        self.transact(|txn| txn.stop(None)).unwrap_or(false)
    }
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Unavailable> {
        let stopped = self.try_transact(|txn| match txn.shared.writable() {
            Ok(()) => txn.stop(Some(job)).then(|| txn.recall()).transpose(),
            Err(Unavailable::Ended) => Ok(None),
            Err(failure) => Err(failure),
        })?;
        let Some((texts, line)) = stopped else {
            return Ok(None);
        };
        if let Some(line) = line {
            self.0.journal.run().sync_through(line)?;
        }
        Ok(Some(texts))
    }

    pub(crate) fn release(&self) -> bool {
        self.transact(|txn| {
            if !txn.is_live() {
                return false;
            }
            if self.0.admission == Admission::Gated && txn.mail().job().is_none() {
                txn.cell.released = true;
            }
            true
        })
        .unwrap_or(false)
    }

    /// Withdraws a gated root's unused release; `None` once it has ended.
    pub(crate) fn revoke(&self) -> Option<Gate> {
        self.transact(|txn| {
            txn.is_live().then(|| {
                if txn.cell.exchange.is_some() || txn.mail().job().is_some() {
                    Gate::Busy
                } else if std::mem::take(&mut txn.cell.released) {
                    Gate::Revoked
                } else {
                    Gate::Shut
                }
            })
        })
        .ok()
        .flatten()
    }

    pub(crate) fn is_live(&self) -> bool {
        self.inspect(|view| view.shared.writable().is_ok())
            .unwrap_or(false)
    }

    pub(crate) fn owes(&self) -> bool {
        self.inspect(|view| view.mail().owes()).unwrap_or(true)
    }

    pub(crate) fn source_depths(&self) -> Vec<(Source, u64)> {
        self.inspect(|view| {
            let users = pending(view.mail())
                .filter(|group| match group {
                    Group::Run(_) => true,
                    Group::One((_, post)) => matches!(post.sender, Sender::Seed(_)),
                })
                .count();
            Source::ALL
                .into_iter()
                .map(|source| {
                    let depth = if source == Source::User {
                        users
                    } else {
                        view.cell
                            .queue
                            .iter()
                            .filter(|slot| slot.source() == source)
                            .count()
                    };
                    (source, u64::try_from(depth).unwrap_or(u64::MAX))
                })
                .collect()
        })
        .unwrap_or_else(|_| Source::ALL.into_iter().map(|source| (source, 0)).collect())
    }

    #[cfg(test)]
    pub(crate) fn queued_posts(&self) -> Vec<PostId> {
        self.inspect(|view| view.cell.queue.iter().filter_map(Item::post).collect())
            .unwrap_or_default()
    }
}
