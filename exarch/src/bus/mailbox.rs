//! The agent's cell: recorded facts and their pending payloads under one lock.

use super::barrier::{Activity, Barrier};
use super::post::Source;
use super::{AgentMessage, Lease, Read, Rewrite, ScheduleId, notice, surface_notice};
use crate::provider::{Pick, Selected};
use crate::record::{
    AgentId, ChildStatus, Commit, Control, ControlState, Emitter as Recorder, JobId, Mail, Model,
    NonEmpty, Post, PostId, Record, Schedule, Schedules, Unavailable, Voice,
};
use ral_core::authority::policy::GrantStack;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use ral_core::process::{CancelCause, Scope, ScopeNode};
use ral_core::shell::runtime::DoneEvent;
use ral_core::sync::LockExt;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::ops::Range;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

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
    Task(AgentMessage),
    Message(AgentMessage),
    Child {
        id: AgentId,
        name: Arc<str>,
        status: ChildStatus,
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
    pub(crate) log_dir: OwnDir,
    pub(crate) started: Instant,
    pub(crate) parent: Option<AgentAddress>,
    pub(crate) fuel: u32,
    pub(crate) home: ScopeNode,
    pub(crate) admission: Admission,
    pub(crate) journal: Recorder,
    pub(crate) barrier: Arc<Barrier>,
}

#[derive(Clone)]
pub(crate) struct WeakAgentAddress(Weak<Shared>);

struct Shared {
    id: AgentId,
    name: Arc<str>,
    log_dir: OwnDir,
    started: Instant,
    parent: Option<AgentAddress>,
    fuel: u32,
    home: ScopeNode,
    admission: Admission,
    journal: Recorder,
    barrier: Arc<Barrier>,
    // A panic can leave the fold disagreeing with the journal: keep poison.
    cell: Mutex<Cell>,
    signal: Condvar,
    #[cfg(test)]
    notifications: AtomicUsize,
    /// At most one `Failed` notice from a failed report reaches the parent.
    failure_noticed: AtomicBool,
    #[cfg(test)]
    after_report_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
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
    cell: MutexGuard<'a, Cell>,
}

pub(crate) struct View<'a> {
    shared: &'a Shared,
    cell: MutexGuard<'a, Cell>,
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
        !self.shared.home.is_cancelled()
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
    pub(crate) fn report(&self) -> Option<&ChildStatus> {
        self.mail().status()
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
    /// Committed and queued, but stable storage failed; it may already have been read.
    Unsynced(Unavailable),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => f.write_str("the agent has ended; nothing was queued"),
            Self::Resting => f.write_str("the agent is resting; nothing was queued"),
            Self::Unsynced(why) => write!(
                f,
                "queued and possibly already read, but not synced: {why}; do not automatically resend; inspect or resume the run first"
            ),
        }
    }
}

impl std::error::Error for Refused {}

impl Queued {
    pub(crate) fn posted(&self) -> Post {
        let (voice, text, from) = match self {
            Self::Input(Input::Human { text, preface }) => {
                return Post {
                    voice: Some(Voice::Human),
                    text: text.clone(),
                    from: None,
                    preface: preface.clone(),
                };
            }
            Self::Input(Input::Task(message)) => {
                (Some(Voice::Peer), message.text.clone(), Some(message.from))
            }
            Self::Input(Input::Message(message)) => {
                (Some(Voice::Peer), message.render(), Some(message.from))
            }
            Self::Input(Input::Child {
                id,
                name,
                status,
                elapsed,
            }) => (
                Some(Voice::Harness),
                notice(name, &status.settlement(), *elapsed),
                Some(*id),
            ),
            Self::Input(Input::Wakeup { text, .. }) => (Some(Voice::Wakeup), text.clone(), None),
            Self::Input(Input::Surface { done }) => {
                (Some(Voice::Harness), surface_notice(done.as_ref()), None)
            }
            Self::Command(command) => (None, command.to_string(), None),
        };
        Post {
            voice,
            text,
            from,
            preface: None,
        }
    }

    fn source(&self) -> Source {
        match self {
            Self::Input(Input::Human { .. }) => Source::User,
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
            Queued::Command(_) | Queued::Input(Input::Child { .. }) => true,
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

    fn schedules_pending(&self) -> bool {
        self.control.mail().returns() && !self.control.schedules().is_empty()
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

fn pending(mail: &Mail) -> impl Iterator<Item = Group<(PostId, &Post)>> {
    runs(mail.pending().map(|item @ (_, post)| {
        if post.voice == Some(Voice::Human) {
            Part::Human {
                item,
                prefaced: post.preface.is_some(),
            }
        } else {
            Part::Post(item)
        }
    }))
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
        !self.shared.home.is_cancelled()
    }
    pub(crate) fn weak(&self) -> WeakAgentAddress {
        WeakAgentAddress(Arc::downgrade(self.shared))
    }

    /// Only a post can append a `Posted` and install its payload together;
    /// a post's line removes no post, so nothing is pruned.
    fn post_with(
        &mut self,
        item: Queued,
        change: Option<Control>,
        tail: Vec<Record>,
    ) -> Result<PostId, Unavailable> {
        let post = item.posted();
        let commit = self.shared.journal.commit_to(
            &mut self.cell.control,
            NonEmpty {
                first: Control::Posted(post),
                rest: change.into_iter().collect(),
            },
            tail,
        )?;
        let id = PostId::of(&commit);
        self.cell.queue.push_back(Item::Posted(id, item));
        self.cell.waiting_for_input = false;
        Ok(id)
    }

    pub(crate) fn post(&mut self, item: Queued) -> Result<PostId, Refused> {
        if !self.is_live() {
            return Err(Refused::Ended);
        }
        if matches!(self.shared.admission, Admission::Parent { .. })
            && self.mail().job().is_none()
            && matches!(&item, Queued::Input(Input::Message(_)))
            && !self.mail().by_parent(&item.posted())
        {
            return Err(Refused::Resting);
        }
        self.post_with(item, None, Vec::new())
            .map_err(|_| Refused::Ended)
    }

    /// Every non-post write removes exactly the payloads its line withdrew or took.
    pub(crate) fn commit(
        &mut self,
        line: NonEmpty<Control>,
        tail: Vec<Record>,
    ) -> Result<Commit, Unavailable> {
        assert!(
            !line
                .iter()
                .any(|record| matches!(record, Control::Posted(_))),
            "only post may append Posted with its payload"
        );
        let cell = &mut *self.cell;
        let commit = self
            .shared
            .journal
            .commit_to(&mut cell.control, line, tail)?;
        let mail = cell.control.mail();
        cell.queue
            .retain(|item| item.post().is_none_or(|id| mail.post(id).is_some()));
        Ok(commit)
    }

    fn append_line(&mut self, line: NonEmpty<Control>) -> Result<(), Unavailable> {
        drop(self.commit(line, Vec::new())?);
        Ok(())
    }

    fn retire_schedules(&self) -> Vec<Control> {
        self.schedules()
            .iter()
            .map(|(label, _)| Control::Unscheduled {
                label: label.to_string(),
            })
            .collect()
    }

    fn report(
        &mut self,
        status: ChildStatus,
        notice: impl FnOnce(ChildStatus) -> Input,
    ) -> Result<(), Unavailable> {
        let owed = self.mail().owes();
        let mut rest = self.retire_schedules();
        let withdrawn = if self.is_live() {
            self.cell
                .queue
                .iter()
                .filter_map(|item| match item {
                    Item::Posted(id, Queued::Input(Input::Wakeup { .. })) => Some(*id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        } else {
            self.mail().pending().map(|(id, _)| id).collect()
        };
        if let Some(posts) = NonEmpty::collect(withdrawn) {
            rest.push(Control::Withdrawn { posts });
        }
        if let Err(failure) = self
            .append_line(NonEmpty {
                first: Control::Status {
                    status: status.clone(),
                },
                rest,
            })
            .and_then(|()| self.shared.journal.sync())
        {
            if owed {
                self.shared.report_failure(notice(ChildStatus::Failed(
                    crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(
                        failure.failure(),
                    )),
                )));
            }
            return Err(failure);
        }
        #[cfg(test)]
        {
            let hook = self
                .shared
                .after_report_commit
                .lock_strict()
                .unwrap()
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }
        if owed && let Some(parent) = &self.shared.parent {
            let _posted = parent.post(notice(status));
        }
        Ok(())
    }

    pub(crate) fn fire(
        &mut self,
        label: &str,
        next_unix_ms: Option<u64>,
        text: String,
    ) -> Result<bool, Unavailable> {
        let schedules = self.schedules();
        let Some((booking, schedule)) = schedules.booked(label).zip(schedules.get(label)) else {
            return Ok(false);
        };
        let posted = !self.cell.queue.iter().any(|item| {
            matches!(item,
            Item::Posted(_, Queued::Input(Input::Wakeup { booking: queued, .. })) if *queued == booking)
        });
        let change = match next_unix_ms {
            Some(next_unix_ms) => Control::Scheduled {
                label: label.to_string(),
                schedule: Schedule {
                    next_unix_ms,
                    fires: schedule.fires + u64::from(posted),
                    ..schedule.clone()
                },
            },
            None => Control::Unscheduled {
                label: label.to_string(),
            },
        };
        if posted {
            self.post_with(
                Queued::Input(Input::Wakeup { booking, text }),
                Some(change),
                Vec::new(),
            )?;
        } else {
            self.append_line(NonEmpty::one(change))?;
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

    pub(crate) fn clear(&mut self) -> Result<(), Unavailable> {
        let posts = NonEmpty::collect(self.cell.queue.iter().filter_map(|item| match item {
            Item::Posted(id, Queued::Input(Input::Child { .. } | Input::Wakeup { .. })) => {
                Some(*id)
            }
            _ => None,
        }));
        let line = posts
            .map(|posts| Control::Withdrawn { posts })
            .into_iter()
            .chain(self.retire_schedules());
        if let Some(line) = NonEmpty::collect(line) {
            self.append_line(line)?;
        }
        self.cell
            .queue
            .retain(|item| !matches!(item, Item::Join(_)));
        Ok(())
    }

    fn recall(&mut self) -> Result<Vec<String>, Unavailable> {
        let runs: Vec<_> = pending(self.mail())
            .filter_map(|group| match group {
                Group::Run(run) => Some(run),
                Group::One(_) => None,
            })
            .collect();
        let texts = runs.iter().map(joined).collect();
        if let Some(posts) = NonEmpty::collect(runs.iter().flatten().map(|(id, _)| *id)) {
            self.append_line(NonEmpty::one(Control::Withdrawn { posts }))?;
        }
        Ok(texts)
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
            let commit = txn.commit(line, tail)?;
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
                .map(|posts| txn.commit(NonEmpty::one(Control::Taken { posts }), tail))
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
                Self::release(&mut self.units, &mut txn.cell);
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
        let shared = &self.mailbox.address().0;
        let _entered = super::transaction::Entered::new(shared, shared.id);
        if let Ok(mut cell) = shared.cell.lock_strict() {
            Self::release(&mut self.units, &mut cell);
        }
        shared.notify();
    }
}

impl Shared {
    fn report_failure(&self, notice: Input) {
        if self.failure_noticed.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(parent) = &self.parent {
            let _posted = parent.post(notice);
        }
    }

    fn poisoned(&self) -> Unavailable {
        let failure = self.journal.cell_poisoned(self.id);
        self.home.cancel(CancelCause::Cancelled);
        self.notify();
        failure
    }

    fn lock(&self) -> Result<MutexGuard<'_, Cell>, Unavailable> {
        self.cell.lock_strict().map_err(|_| self.poisoned())
    }

    fn notify(&self) {
        #[cfg(test)]
        self.notifications.fetch_add(1, Ordering::Relaxed);
        self.signal.notify_all();
    }
}

impl AgentMailbox {
    pub(crate) fn new(identity: AgentIdentity, control: ControlState) -> Self {
        assert!(
            control.mail().pending().next().is_none()
                && control.mail().job().is_none()
                && control.schedules().is_empty(),
            "an agent's cell must start with reconciled mail and schedules"
        );
        let AgentIdentity {
            id,
            name,
            log_dir,
            started,
            parent,
            fuel,
            home,
            admission,
            journal,
            barrier,
        } = identity;
        Self(AgentAddress(Arc::new(Shared {
            id,
            name,
            log_dir,
            started,
            parent,
            fuel,
            home,
            admission,
            journal,
            barrier,
            cell: Mutex::new(Cell {
                control,
                queue: VecDeque::new(),
                generation: 0,
                stopped: false,
                released: false,
                activity: None,
                since: Instant::now(),
                exchange: None,
                waiting_for_input: true,
                busy: false,
                last_exchange: None,
                rung: BTreeMap::new(),
                rebind: None,
            }),
            signal: Condvar::new(),
            #[cfg(test)]
            notifications: AtomicUsize::new(0),
            failure_noticed: AtomicBool::new(false),
            #[cfg(test)]
            after_report_commit: Mutex::new(None),
        })))
    }

    pub(crate) fn address(&self) -> &AgentAddress {
        &self.0
    }
    #[cfg(test)]
    pub(crate) fn home(&self) -> Scope {
        self.address().home().clone()
    }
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

    #[allow(
        clippy::significant_drop_tightening,
        reason = "the transaction guard is handed to the condvar and reacquired for the next iteration"
    )]
    pub(crate) fn next(&mut self, owing: bool) -> Next<'_> {
        let shared = &self.address().0;
        let mut entered = super::transaction::Entered::new(shared, shared.id);
        let Ok(cell) = shared.lock() else {
            return Next::Ended;
        };
        let mut txn = Txn { shared, cell };
        txn.cell.activity = None;
        txn.cell.exchange = None;
        loop {
            if !txn.is_live() {
                txn.cell.rebind = None;
                return Next::Ended;
            }
            if let Some(req) = txn.cell.rebind.take() {
                return Next::Rebind(req);
            }
            if !txn.cell.rung.is_empty() {
                return Next::Rung;
            }
            txn.cell.busy = owing;
            let index = txn.cell.next_index(shared.admission);
            if let Some(index) = index
                && let Some(activity) = shared.barrier.lease()
            {
                let group = txn
                    .cell
                    .groups(index..txn.cell.queue.len())
                    .next()
                    .expect("the ready slot opens a unit");
                let unit = txn.cell.lend(group);
                let exchange = matches!(unit, Unit::Input(_)).then(|| Lease::under(&shared.home));
                txn.cell.exchange = exchange.as_ref().map(Lease::node);
                txn.cell.waiting_for_input = false;
                txn.cell.activity = Some(activity);
                drop(txn);
                drop(entered);
                let hand = Hand {
                    mailbox: self,
                    units: VecDeque::from([unit]),
                };
                return match exchange {
                    Some(exchange) => Next::Take { hand, exchange },
                    None => Next::Hand(hand),
                };
            }
            // An item ready to be taken up waits only on a hold.
            let held = index.is_some();
            let wait = match (txn.mail().job(), shared.admission) {
                (Some(job), _) if !held && !owing && !txn.cell.schedules_pending() => {
                    let stopped = txn.cell.stopped;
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
                (None, Admission::Parent { idle }) if !held => {
                    let remaining = idle.saturating_sub(txn.cell.since.elapsed());
                    if remaining.is_zero() {
                        shared.home.cancel(CancelCause::TimedOut);
                        shared.notify();
                        return Next::Ended;
                    }
                    PARK_POLL.min(remaining)
                }
                _ => PARK_POLL,
            };
            if !shared.journal.is_synced() {
                drop(txn.cell);
                drop(entered);
                if shared.journal.sync().is_err() {
                    return Next::Ended;
                }
                entered = super::transaction::Entered::new(shared, shared.id);
                let Ok(cell) = shared.lock() else {
                    return Next::Ended;
                };
                txn.cell = cell;
                continue;
            }
            txn.cell.waiting_for_input = !held && !owing && !txn.cell.schedules_pending();
            let waited = crate::site::site!(super::transaction::Silent::CellWait,
            &shared.signal => wait_timeout_while(txn.cell, wait, |cell: &mut Cell| {
                !shared.home.is_cancelled() && cell.rebind.is_none() && cell.rung.is_empty()
                    && (cell.next_index(shared.admission).is_none() || shared.barrier.is_held())
            }));
            if let Ok((cell, _)) = waited {
                txn.cell = cell;
            } else {
                shared.poisoned();
                return Next::Ended;
            }
        }
    }

    pub(crate) fn drain(&mut self) -> Hand<'_> {
        let units = self
            .transact(|txn| txn.cell.lend_prefix())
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
            let surfaces = NonEmpty::collect(txn.cell.queue.iter().filter_map(|slot| match slot {
                Item::Posted(id, Queued::Input(Input::Surface { .. })) => Some(*id),
                _ => None,
            }));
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

    pub(crate) fn clear_joins(&self) {
        let _ = self.transact(|txn| {
            txn.cell.queue.retain(|item| !matches!(item, Item::Join(_)));
        });
    }
}

impl Drop for AgentMailbox {
    fn drop(&mut self) {
        self.address().end_life();
        // Even a poisoned cell must release its hold lease and rebind sender.
        let mut cell = self.address().0.cell.lock_ignore_poison();
        cell.activity = None;
        cell.rebind = None;
        cell.queue.clear();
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
    pub(crate) fn log_dir(&self) -> &OwnDir {
        &self.0.log_dir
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

    /// Delivers the terminal `status`; a poisoned cell still owes the parent one failure.
    pub(crate) fn deliver_report(&self, status: ChildStatus) -> Result<(), Unavailable> {
        let notice = |status| Input::Child {
            id: self.id(),
            name: Arc::clone(self.name_arc()),
            status,
            elapsed: self.elapsed(),
        };
        // Only cell poison falls back here; `Txn::report` handles recording failures.
        self.transact(|txn| txn.report(status, notice))
            .inspect_err(|poisoned| {
                self.0.report_failure(notice(ChildStatus::Failed(
                    crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(
                        poisoned.failure(),
                    )),
                )));
            })?
    }

    /// Merges a poisoned cell and a failed operation into one error.
    pub(crate) fn try_transact<T>(
        &self,
        f: impl FnOnce(&mut Txn<'_>) -> Result<T, Unavailable>,
    ) -> Result<T, Unavailable> {
        self.transact(f)?
    }

    pub(crate) fn inspect<'a, T>(
        &'a self,
        f: impl FnOnce(&View<'a>) -> T,
    ) -> Result<T, Unavailable> {
        let _entered = super::transaction::Entered::new(&self.0, self.id());
        let cell = self.0.lock()?;
        Ok(f(&View {
            shared: &self.0,
            cell,
        }))
    }

    pub(crate) fn transact<T>(&self, f: impl FnOnce(&mut Txn<'_>) -> T) -> Result<T, Unavailable> {
        let _entered = super::transaction::Entered::new(&self.0, self.id());
        let value = {
            let cell = self.0.lock()?;
            f(&mut Txn {
                shared: &self.0,
                cell,
            })
        };
        self.0.notify();
        Ok(value)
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

    pub(crate) fn ring(&self, label: String, id: ScheduleId) {
        let _entered = super::transaction::Entered::new(&self.0, self.0.id);
        if let Ok(mut cell) = self.0.cell.lock_strict()
            && !self.0.home.is_cancelled()
        {
            cell.rung
                .entry(label)
                .and_modify(|rung| {
                    if rung.get() < id.get() {
                        *rung = id;
                    }
                })
                .or_insert(id);
        }
        self.0.notify();
    }

    pub(crate) fn queue_join(&self, id: AgentId) {
        let _ = self.transact(|txn| {
            if txn.is_live() {
                txn.cell.queue.push_back(Item::Join(id));
                txn.cell.waiting_for_input = false;
            }
        });
    }

    pub(crate) fn post(&self, input: Input) -> Result<(), Refused> {
        self.transact(|txn| txn.post(Queued::Input(input)))
            .map_err(|_| Refused::Ended)??;
        self.0.journal.sync().map_err(Refused::Unsynced)
    }

    /// The post `command` became.
    pub(crate) fn command(&self, command: Command) -> Result<PostId, Refused> {
        let post = self
            .transact(|txn| txn.post(Queued::Command(command)))
            .map_err(|_| Refused::Ended)??;
        self.0.journal.sync().map_err(Refused::Unsynced)?;
        Ok(post)
    }

    /// Commits `[Posted] + tail` iff the agent is live and `generation` current.
    pub(crate) fn post_surface(&self, generation: u64, done: Option<DoneEvent>, tail: Vec<Record>) {
        let _ = self.try_transact(|txn| {
            if txn.is_live() && txn.generation() == generation {
                txn.post_with(Queued::Input(Input::Surface { done }), None, tail)?;
            }
            Ok(())
        });
    }

    pub(crate) fn steer(&self, text: String, preface: Option<String>) -> Result<(), Refused> {
        self.post(Input::Human { text, preface })
    }

    pub(crate) fn message(&self, from: &Self, text: String) -> Result<(), Refused> {
        self.post(Input::Message(AgentMessage {
            from: from.id(),
            from_name: from.name().to_owned(),
            text,
        }))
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
            pending(view.mail())
                .filter_map(|group| match group {
                    Group::Run(run) => Some(joined(&run)),
                    Group::One((_, post)) => {
                        (commands && post.voice.is_none()).then(|| post.text.clone())
                    }
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub(crate) fn recall(&self) -> Result<Vec<String>, Unavailable> {
        let texts = self.try_transact(|txn| {
            self.0.journal.check_available()?;
            if txn.is_live() {
                txn.recall()
            } else {
                Ok(Vec::new())
            }
        })?;
        self.0.journal.sync()?;
        Ok(texts)
    }

    pub(crate) fn stop_current(&self) -> bool {
        self.transact(|txn| txn.stop(None)).unwrap_or(false)
    }
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Unavailable> {
        let texts = self.try_transact(|txn| {
            self.0.journal.check_available()?;
            txn.stop(Some(job)).then(|| txn.recall()).transpose()
        })?;
        if texts.is_some() {
            self.0.journal.sync()?;
        }
        Ok(texts)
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

    pub(crate) fn end(&self, cause: CancelCause) {
        let _ended = self.transact(|txn| txn.shared.home.cancel(cause));
    }

    /// End this home and every descendant; teardown remains the owner's work.
    pub(crate) fn end_life(&self) {
        self.end(CancelCause::Cancelled);
    }

    pub(crate) fn is_live(&self) -> bool {
        self.inspect(View::is_live).unwrap_or(false)
    }

    pub(crate) fn owes(&self) -> bool {
        self.inspect(View::owes).unwrap_or(true)
    }

    pub(crate) fn source_depths(&self) -> Vec<(Source, u64)> {
        self.inspect(|view| {
            let users = pending(view.mail())
                .filter(|group| matches!(group, Group::Run(_)))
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

    /// Pause with this cell locked, after Status and before the parent's post.
    #[cfg(test)]
    pub(crate) fn after_report_commit(&self, hook: impl FnOnce() + Send + 'static) {
        *self.0.after_report_commit.lock_strict().unwrap() = Some(Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn queued_posts(&self) -> Vec<PostId> {
        self.inspect(|view| view.cell.queue.iter().filter_map(Item::post).collect())
            .unwrap_or_default()
    }
}
