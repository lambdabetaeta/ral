//! A window on an exarchate: a fold of its log and a sender of actions, over a
//! stream of bytes. It asks the exarchate for nothing but its accounts.

pub(crate) mod accounts;
pub use accounts::{AccountModels, Answer, Question};
pub(crate) mod attach;
pub use attach::{LiveExarchate, elsewhere, places, quit, reach, reopen};
mod away;
use away::{Away, Redial};
mod replica;
use replica::Replica;
#[cfg(any(test, feature = "test-util"))]
mod scripted;
pub(crate) mod start;
pub use start::begin;
pub(crate) mod messages;
mod send;
pub(crate) mod serve;
pub(crate) mod socket;
mod window_log;

use crate::agent_directory::UserAction;
pub use crate::agent_directory::Vitals;
use crate::agent_directory::{LiveUpdate, TextUpdate};
use crate::app::now_unix_ms;
pub use crate::board::{PAGE, Page, Posts};
use crate::failure::one_line;
pub use crate::provider::PickByName;
pub use crate::record::AgentCommand;
pub use crate::record::posting::Posting;
use crate::record::{AgentId, Commit, Cursor, Ledger, Proposal, Resumed, Token, UserMessage};
use messages::{
    ExarchateInfo, FromWindow, Greeting, LOG_LINE, Past, SHAPE, ToWindow, send, shape_of,
};
#[cfg(any(test, feature = "test-util"))]
pub use scripted::{scripted, scripted_elsewhere};
use send::{ActionSender, refused};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
pub use window_log::WindowLog;

/// One stream to an exarchate: what it says, and where to speak.
pub type Ends = (Box<dyn io::Read + Send>, Box<dyn Write + Send>);
/// A new stream to the exarchate.
pub(crate) type Dial<'a> = dyn Fn() -> io::Result<Ends> + 'a;
type Input = BufReader<Box<dyn io::Read + Send>>;

/// What the stream brings: a line of the log, or another message.
#[allow(
    clippy::large_enum_variant,
    reason = "a word is handed on whole without an extra allocation"
)]
enum Incoming {
    /// Of a stream dialled again, and before all else: where to speak.
    Out(Box<dyn Write + Send>),
    Line(Vec<u8>),
    Word(ToWindow),
}

fn broken(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// The next line of the stream, its end included, or `None` where there is none: a line cut short
/// is the stream's end.
fn next_line(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line)?;
    Ok(line.ends_with(b"\n").then_some(line))
}

fn parse_incoming(line: Vec<u8>) -> io::Result<Incoming> {
    if line.starts_with(LOG_LINE) {
        return Ok(Incoming::Line(line));
    }
    serde_json::from_slice(&line)
        .map(Incoming::Word)
        .map_err(|why| {
            broken(format!(
                "the exarchate sent what is neither a line of its log nor a word: {}",
                one_line(&why.to_string())
            ))
        })
}

/// The next of the stream, or `None` at its end.
fn hear(input: &mut impl BufRead) -> io::Result<Option<Incoming>> {
    next_line(input)?.map(parse_incoming).transpose()
}

/// The greeting in the first line that an exarchate says.
fn greeted(line: Vec<u8>) -> io::Result<Greeting> {
    if let Some(shape) = shape_of(&line)
        && shape != SHAPE
    {
        return Err(broken(format!(
            "it was begun by another version of this program, which alone can open or end it (shape \
             {shape}, here {SHAPE})"
        )));
    }
    match parse_incoming(line)? {
        Incoming::Word(ToWindow::Greeting(greeting)) => Ok(greeting),
        Incoming::Word(ToWindow::Refused(why)) => Err(broken(one_line(&why))),
        _ => Err(broken("the exarchate did not begin with a greeting")),
    }
}

fn hello(out: &mut impl Write, window: Token, past: Option<Past>) {
    let hello = FromWindow::Hello {
        shape: SHAPE,
        window,
        past,
    };
    // A stream that is already gone says why when it is read.
    let _ = send(out, &hello).and_then(|()| out.flush());
}

/// The greeting, as the first of the stream.
fn greeting(input: &mut impl BufRead) -> io::Result<Greeting> {
    greeted(next_line(input)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the exarchate ended the stream without a greeting: it ended or was killed first, \
             perhaps for want of memory. `exarch list` says which ones live",
        )
    })?)
}

/// What a window holds of one agent that the log does not record.
pub struct LiveState {
    /// The unfinished texts, as the exarchate said them last.
    pub answer: String,
    pub thought: String,
    pub vitals: Vitals,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a slice is handed on whole without an extra allocation"
)]
pub enum WindowEvent {
    /// Not of one that was closed, or cut, when the window came: its slices come without.
    Born(AgentId),
    /// Between the slices from before the resume and those since.
    Resumed(AgentId, Resumed),
    Slice(Commit),
    /// An agent's live state changed.
    LiveState,
    Fault(AgentId, String),
    /// It has ended, with what went wrong in that.
    Gone(AgentId, Vec<String>),
    /// Messages that left the queue untaken; `lost` if nobody asked for them.
    Back {
        agent: AgentId,
        messages: Vec<UserMessage>,
        lost: bool,
    },
    Declined {
        agent: AgentId,
        why: String,
        back: Option<UserMessage>,
    },
    Certified,
    Trouble(String),
    /// A part of what answers the question of that number.
    Answer(u64, Answer),
    /// There is no link any more, or there is again, as [`Window::lost_link`] says.
    Link,
    Ended,
    Lost(String),
}

pub struct Window {
    log: WindowLog,
    actions: ActionSender,
    greeting: Greeting,
    greeted: Instant,
    born: BTreeSet<AgentId>,
    /// The slices of the agents yet to be born here: each waits for its birth to
    /// be certified.
    held: BTreeMap<AgentId, Vec<Commit>>,
    one_place: bool,
    live: BTreeMap<AgentId, LiveState>,
    events: VecDeque<WindowEvent>,
    stream: Stream,
    /// Without it, a window ends with its stream.
    redial: Option<Redial>,
    away: Option<Away>,
    /// What was agreed of it is folded before the stream is taken.
    replica: Option<Replica>,
}

enum Stream {
    /// There is no exarchate yet.
    None,
    Open(Receiver<io::Result<Incoming>>),
    /// The exarchate is over.
    Ended,
    Lost(String),
}

/// Read the stream, from its greeting on, no faster than the window takes it.
fn read(mut input: Input, incoming: SyncSender<io::Result<Incoming>>, notify: impl Fn()) {
    let greeting =
        greeting(&mut input).map(|greeting| Incoming::Word(ToWindow::Greeting(greeting)));
    // Handed on, a beat would start every bounded wait anew.
    let rest = std::iter::from_fn(|| hear(&mut input).transpose())
        .filter(|next| !matches!(next, Ok(Incoming::Word(ToWindow::Beat {}))));
    for next in std::iter::once(greeting).chain(rest) {
        let failed = next.is_err();
        if incoming.send(next).is_err() || failed {
            break;
        }
        notify();
    }
    // The end is to be heard when it is told of.
    drop(incoming);
    notify();
}

/// A stream not yet greeted, and so no window. Dropping it gives up what it starts.
pub struct Opening {
    actions: ActionSender,
    incoming: Receiver<io::Result<Incoming>>,
    /// What its [`Window`] will have.
    replica: Option<Replica>,
    redial: Option<Redial>,
}

impl Opening {
    /// Say hello on `ends`, and call `notify` whenever there is more to hear, the greeting first.
    ///
    /// # Errors
    /// The system gives no thread or no random name.
    fn on(
        (input, mut out): Ends,
        replica: Option<(Replica, Past)>,
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (replica, past) = replica.unzip();
        let window = Token::mint()?;
        hello(&mut out, window.clone(), past);
        let (sender, incoming) = mpsc::sync_channel(16);
        let input = BufReader::new(input);
        // Nobody waits for it: on Windows a shutdown wakes no read, so an exarchate that hangs
        // keeps it.
        let _reading = thread::Builder::new().spawn(move || read(input, sender, notify))?;
        let actions = ActionSender::new(window, Some(out));
        Ok(Self {
            actions,
            incoming,
            replica,
            redial: None,
        })
    }

    /// The window, or why there is none; this again while neither is known.
    ///
    /// # Errors
    /// It is not greeted yet.
    pub fn poll(self: Box<Self>) -> Result<io::Result<Window>, Box<Self>> {
        match self.incoming.try_recv() {
            Err(TryRecvError::Empty) => Err(self),
            first => Ok(self.window(first.ok())),
        }
    }

    /// The window, which is to be greeted within `limit`.
    fn within(self, limit: Duration) -> io::Result<Window> {
        let first = match self.incoming.recv_timeout(limit) {
            Err(RecvTimeoutError::Timeout) => return Err(socket::no_greeting(limit)),
            first => first.ok(),
        };
        self.window(first)
    }

    fn window(self, first: Option<io::Result<Incoming>>) -> io::Result<Window> {
        match first.transpose()? {
            Some(Incoming::Word(ToWindow::Greeting(greeting))) => {
                let replica = (self.replica).and_then(|replica| replica.greeted(greeting.agreed));
                let mut window = Window::new(greeting, self.actions, Stream::Open(self.incoming));
                (window.replica, window.redial) = (replica, self.redial);
                Ok(window)
            }
            _ => Err(broken("the exarchate did not begin with a greeting")),
        }
    }
}

impl Window {
    /// Say hello on a new stream, and read the greeting.
    ///
    /// # Errors
    /// The exarchate cannot be reached, or is of another shape.
    #[cfg(test)]
    pub(crate) fn open(dial: &Dial<'_>) -> io::Result<Self> {
        Self::on(dial()?, None)
    }

    /// Say hello on `ends` and wait for the greeting; for the rest as [`Opening::on`].
    pub(crate) fn on(ends: Ends, replica: Option<(Replica, Past)>) -> io::Result<Self> {
        Opening::on(ends, replica, || {})?.within(Duration::MAX)
    }

    /// A window before there is an exarchate: it has seen nothing and hears nothing.
    ///
    /// # Errors
    /// The system gives no random name.
    pub(crate) fn before(info: ExarchateInfo) -> io::Result<Self> {
        let greeting = Greeting {
            shape: SHAPE,
            now: now_unix_ms(),
            run_info: info,
            session: None,
            written: Cursor::start(),
            certified: 0,
            open: BTreeSet::new(),
            troubles: 0,
            agreed: false,
        };
        let actions = ActionSender::new(Token::mint()?, None);
        Ok(Self::new(greeting, actions, Stream::None))
    }

    fn new(greeting: Greeting, actions: ActionSender, stream: Stream) -> Self {
        Self {
            log: WindowLog::new(),
            actions,
            greeting,
            greeted: Instant::now(),
            born: BTreeSet::new(),
            held: BTreeMap::new(),
            one_place: false,
            live: BTreeMap::new(),
            events: VecDeque::new(),
            stream,
            redial: None,
            away: None,
            replica: None,
        }
    }

    /// All agents are shown in one place, so every slice comes in the order of the log, and none
    /// waits for a birth to be certified.
    pub fn in_one_place(&mut self) {
        self.one_place = true;
    }

    /// From now on a lost stream is dialled again, if there is a way.
    pub(crate) fn heal(&mut self, redial: Option<Redial>) {
        self.redial = redial;
    }

    /// Whether the exarchate is on another machine, whose home is not this one's.
    pub(crate) const fn elsewhere(&self) -> bool {
        self.redial.is_some()
    }

    /// What to say while the link to the exarchate is lost, and is dialled again.
    pub fn lost_link(&self) -> Option<&str> {
        self.away.as_ref().map(|away| away.said.as_str())
    }

    /// Whether there is an exarchate, and not only a window before one.
    pub(crate) fn started(&self) -> bool {
        !matches!(self.stream, Stream::None)
    }

    pub(crate) fn into_log(self) -> WindowLog {
        self.log
    }

    /// The exarchate's own folder, which holds its log.
    pub fn dir(&self) -> &str {
        &self.greeting.run_info.run
    }

    pub(crate) fn info(&self) -> &ExarchateInfo {
        &self.greeting.run_info
    }

    /// The next event, waiting for it. After the end it is the end again.
    pub(crate) fn wait(&mut self) -> WindowEvent {
        self.within(Duration::MAX).expect("a wait with no end")
    }

    /// The next event, or `None` if there is none within `limit`, whatever else is heard.
    pub fn within(&mut self, limit: Duration) -> Option<WindowEvent> {
        let deadline = Instant::now().checked_add(limit);
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            let folded = self.log.written().end;
            if let Some(line) = (self.replica.as_mut()).and_then(|replica| replica.next(folded)) {
                if let Err(why) = line.and_then(|line| self.line(&line)) {
                    // To go on with the stream would leave a gap.
                    self.replica = None;
                    self.lose(&why);
                }
                continue;
            }
            let next = match &self.stream {
                Stream::None => return None,
                Stream::Open(incoming) => incoming.recv_timeout(
                    deadline.map_or(limit, |at| at.saturating_duration_since(Instant::now())),
                ),
                Stream::Ended => return Some(WindowEvent::Ended),
                Stream::Lost(why) => return Some(WindowEvent::Lost(why.clone())),
            };
            let incoming = match next {
                Ok(incoming) => incoming,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(
                    "the connection ended before the exarchate said that it was over",
                )),
            };
            match incoming.and_then(|incoming| self.apply(incoming)) {
                Ok(()) => self.come_back(),
                Err(why) => self.lose(&why),
            }
        }
    }

    /// The stream has failed. If it was cut, and is not wrong in itself, it is dialled again.
    fn lose(&mut self, why: &io::Error) {
        let (redial, before) = (self.redial.take(), self.away.take());
        self.end(Stream::Lost(why.to_string()));
        let Some(redial) = redial.filter(|_| why.kind() != io::ErrorKind::InvalidData) else {
            return;
        };
        let rejoin = (self.actions).rejoin(self.log.written().end, self.greeting.troubles);
        match Away::begin(&redial, before, why, rejoin) {
            Ok((away, incoming)) => {
                self.stream = Stream::Open(incoming);
                (self.redial, self.away) = (Some(redial), Some(away));
                self.events.push_back(WindowEvent::Link);
            }
            Err(why) => self.stream = Stream::Lost(why.to_string()),
        }
    }

    /// Speak again, once all is read that the log held at the new greeting.
    fn come_back(&mut self) {
        let read = self.log.written();
        let back = |away: &mut Away| away.written.is_some_and(|written| written <= read);
        if self.away.take_if(back).is_some() {
            self.events.extend(self.actions.untaken());
            self.events.push_back(WindowEvent::Link);
            // What was asked before may not have arrived.
            self.sync(read.commit);
        }
    }

    /// Past where the log stood at the greeting, with all of that handed out.
    pub fn caught_up(&self) -> bool {
        self.log.written() >= self.greeting.written
            && self.events.is_empty()
            && self
                .held
                .values()
                .all(|slices| slices[0].number() > self.greeting.written.commit)
    }

    pub fn log(&self) -> &WindowLog {
        &self.log
    }

    /// Open, and not gone.
    pub fn lives(&self, agent: AgentId) -> bool {
        self.born.contains(&agent)
            && self.log.is_open(agent)
            && self
                .live
                .get(&agent)
                .is_none_or(|live| live.vitals.gone.is_none())
    }

    pub fn live_state(&self, agent: AgentId) -> Option<&LiveState> {
        self.live.get(&agent)
    }

    /// How many agents but `root` live and have work outstanding.
    #[must_use]
    pub fn others_at_work(&self, root: AgentId) -> u32 {
        let at_work = self.live.iter().filter(|&(&agent, live)| {
            agent != root && self.lives(agent) && live.vitals.state.pending()
        });
        u32::try_from(at_work.count()).unwrap_or(u32::MAX)
    }

    /// The time by the exarchate's clock.
    pub(crate) fn now(&self) -> u64 {
        let since = u64::try_from(self.greeted.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.greeting.now.saturating_add(since)
    }

    pub fn post(&mut self, agent: AgentId, message: impl Into<UserMessage>) {
        self.send(agent, UserAction::Post(message.into()));
    }

    pub fn command(&mut self, agent: AgentId, command: AgentCommand) {
        self.send(agent, UserAction::Command(command));
    }

    /// The change of a config file that `agent` asks for, and the line that made it; none once this
    /// window has answered it.
    #[must_use]
    pub fn proposal(&self, agent: AgentId) -> Option<(u64, &Proposal)> {
        let answered = |at| {
            (self.actions.unborne(agent))
                .any(|sent| matches!(sent, UserAction::Answer { line, .. } if *line == at))
        };
        (self.log.proposal(agent)).filter(|(line, _)| self.lives(agent) && !answered(*line))
    }

    pub fn answer(&mut self, agent: AgentId, line: u64, yes: bool) {
        self.send(agent, UserAction::Answer { line, yes });
    }

    /// Whether `commit` takes up what this window asked.
    #[must_use]
    pub fn asked(&self, commit: &Commit) -> bool {
        self.actions.asked(commit)
    }

    /// Take back the queued prompts.
    pub fn recall(&mut self, agent: AgentId) {
        self.send(agent, UserAction::Recall);
    }

    /// Stop the job this window sees, or what the agent does without one, and take the
    /// queued prompts back.
    pub fn stop(&mut self, agent: AgentId) {
        self.send(agent, UserAction::Stop(self.log.job(agent)));
    }

    /// Dismiss `agent` and all below it.
    pub fn dismiss(&mut self, agent: AgentId) {
        self.send(agent, UserAction::Dismiss);
    }

    /// The human prompts of `agent` that wait, those still on their way to it last.
    #[must_use]
    pub fn waiting(&self, agent: AgentId) -> Vec<String> {
        let mut waiting = self.log.recallable(agent);
        waiting.extend(self.actions.on_their_way(agent).map(ToString::to_string));
        waiting
    }

    /// Whether a post, a rewind, a Stop, a recall or a dismissal of `agent` is not settled yet.
    #[must_use]
    pub fn moving(&self, agent: AgentId) -> bool {
        self.actions.moving(agent) || self.actions.rewinding(agent)
    }

    /// Whether a rewind of `agent` is neither taken up nor refused yet.
    #[must_use]
    pub fn rewinding(&self, agent: AgentId) -> bool {
        let rewind = |command: &AgentCommand| matches!(command, AgentCommand::Rewind(_));
        self.log.waits(agent, rewind) || self.actions.rewinding(agent)
    }

    /// Whether a recall would take back a prompt of `agent`, though it be still
    /// on its way there, or words are on their way back.
    pub(crate) fn may_recall(&self, agent: AgentId) -> bool {
        !self.log.recallable(agent).is_empty() || self.actions.moving(agent)
    }

    /// Return unsettled actions and text still due back to this window.
    #[must_use]
    pub fn unsettled(&self) -> Vec<String> {
        self.actions.unsettled()
    }

    /// Whether a Stop, a recall or a dismissal of `agent` is still unsettled.
    #[cfg(test)]
    pub(crate) fn taking_back(&self, agent: AgentId) -> bool {
        self.actions.taking_back(agent)
    }

    pub fn certified(&self, line: u64) -> bool {
        line <= self.greeting.certified
    }

    /// Ask that the log be certified through `line`; [`WindowEvent::Certified`] answers.
    pub fn sync(&mut self, line: u64) {
        if !self.certified(line) {
            let _ = self.actions.send(&FromWindow::Sync(line));
        }
    }

    /// Of a window that hears no more, its own prompts for `agent` that it saw no line bear; then
    /// the prompts in doubt, its own that a line not certified bears, those that one took back, and
    /// all that a Stop, recall or dismissal without an answer may have taken; and what else it sent for
    /// `agent` and saw no line bear.
    #[must_use]
    pub fn into_unlogged(
        mut self,
        agent: AgentId,
    ) -> (Vec<UserMessage>, Vec<UserMessage>, Vec<String>) {
        let (mut unborne, mut others, mut taking_back) = (Vec::new(), Vec::new(), false);
        for action in self.actions.unborne(agent) {
            match action {
                UserAction::Post(message) => unborne.push(message.clone()),
                other => others.push(other.to_string()),
            }
            taking_back |= send::takes_back(action);
        }
        // Of an exarchate that is over the whole log is here.
        taking_back &= !matches!(self.stream, Stream::Ended);
        let mut unsure = self.actions.uncertified();
        let in_doubt =
            |post| taking_back || self.actions.posted(agent, post) && !self.certified(post.get());
        unsure.extend(self.log.recallable_of(agent, in_doubt));
        (unborne, unsure, others)
    }

    /// Have the exarchate read the accounts anew; `gone` is used no more from now on.
    pub fn accounts(&mut self, gone: Option<String>) {
        let _ = self.actions.send(&FromWindow::Accounts { gone });
    }

    /// Ask about the exarchate's accounts. The answers bear the `number`; those that a lost link
    /// had not brought never come.
    pub fn ask(&mut self, number: u64, question: Question) {
        if self.away.is_none() {
            let _ = self.actions.send(&FromWindow::Ask { number, question });
        }
    }

    /// Tell the exarchate to end. This window then ends with its stream; if it returns `false`, the
    /// exarchate was not told, and the window goes on.
    pub fn quit(&mut self) -> bool {
        if self.away.is_none() && self.actions.send(&FromWindow::Quit {}) {
            self.redial = None;
        }
        self.redial.is_none()
    }

    fn send(&mut self, agent: AgentId, action: UserAction) {
        if self.away.is_some() {
            let why = "not sent: there is no link".into();
            return self.events.push_back(refused(agent, action, why));
        }
        let heals = self.redial.is_some();
        self.events.extend(self.actions.act(agent, action, heals));
    }

    fn end(&mut self, stream: Stream) {
        self.actions.hang_up();
        (self.redial, self.away) = (None, None);
        self.stream = stream;
    }

    fn apply(&mut self, incoming: Incoming) -> io::Result<()> {
        let word = match incoming {
            Incoming::Line(line) => {
                self.line(&line)?;
                self.replica
                    .take_if(|replica| replica.append(&line).is_err());
                return Ok(());
            }
            Incoming::Out(out) => {
                self.actions.speak_on(out);
                return Ok(());
            }
            Incoming::Word(word) => word,
        };
        match word {
            ToWindow::LiveUpdate(update) => return self.apply_live_update(update),
            ToWindow::Certified(line) => self.certify_to(line),
            ToWindow::Declined { action, why } => {
                self.events.extend(self.actions.declined(action, why));
            }
            ToWindow::Answer { number, answer } => {
                self.events.push_back(WindowEvent::Answer(number, answer));
            }
            ToWindow::Trouble(trouble) => {
                self.greeting.troubles += 1;
                self.events.push_back(WindowEvent::Trouble(trouble));
            }
            ToWindow::Beat {} => {}
            ToWindow::Ended {} => self.end(Stream::Ended),
            ToWindow::Greeting(greeting) if let Some(away) = &mut self.away => {
                away.written = Some(greeting.written);
                self.greeting.certified = greeting.certified;
                // Its own clock stood still while the machine slept.
                (self.greeting.now, self.greeted) = (greeting.now, Instant::now());
            }
            ToWindow::Greeting(_) | ToWindow::Refused(_) => {
                return Err(broken("the exarchate greeted twice"));
            }
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8]) -> io::Result<()> {
        let actions = &mut self.actions;
        let commits = self.log.read(line, |before, commits| {
            for commit in commits {
                actions.observe(before, commit);
            }
        })?;
        for commit in commits {
            if commit.answers()
                && let Some(live) = self.live.get_mut(&commit.agent())
            {
                live.answer.clear();
                live.thought.clear();
            }
            let unborn = !self.born.contains(&commit.agent())
                && (commit.number() > self.greeting.written.commit
                    || self.greeting.open.contains(&commit.agent()));
            if unborn {
                self.held.entry(commit.agent()).or_default().push(commit);
            } else {
                self.events.push_back(WindowEvent::Slice(commit));
            }
        }
        self.announce_births();
        let end = self.log.written().end;
        let resumed = self.greeting.run_info.resumed.iter();
        let here =
            resumed.filter(|&(agent, resumed)| resumed.bytes == end && self.born.contains(agent));
        self.events
            .extend(here.map(|(&agent, &resumed)| WindowEvent::Resumed(agent, resumed)));
        Ok(())
    }

    fn certify_to(&mut self, line: u64) {
        self.greeting.certified = line;
        self.announce_births();
        self.events.extend(self.actions.certified(line));
        self.events.push_back(WindowEvent::Certified);
    }

    /// Hand out the birth of each held agent whose first line is certified, and all held of it.
    fn announce_births(&mut self) {
        let (certified, one_place) = (self.greeting.certified, self.one_place);
        let due =
            (self.held).extract_if(.., |_, slices| one_place || slices[0].number() <= certified);
        for (agent, slices) in due {
            let _ = self.born.insert(agent);
            self.events.push_back(WindowEvent::Born(agent));
            self.events
                .extend(slices.into_iter().map(WindowEvent::Slice));
        }
    }

    fn apply_live_update(&mut self, update: LiveUpdate) -> io::Result<()> {
        let LiveUpdate {
            agent,
            answer,
            thought,
            vitals,
        } = update;
        let was = self.live.get(&agent).map(|live| &live.vitals);
        let fault = (vitals.fault.clone())
            .filter(|fault| was.is_none_or(|was| was.fault.as_ref() != Some(fault)));
        let gone = (vitals.gone.clone()).filter(|_| was.is_none_or(|was| was.gone.is_none()));
        let live = self.live.entry(agent).or_insert_with(|| LiveState {
            answer: String::new(),
            thought: String::new(),
            vitals: vitals.clone(),
        });
        answer.apply(&mut live.answer)?;
        thought.apply(&mut live.thought)?;
        live.vitals = vitals;
        // Whoever is not born by now never will be.
        if self.born.contains(&agent) {
            self.events.push_back(WindowEvent::LiveState);
            self.events
                .extend(fault.map(|fault| WindowEvent::Fault(agent, fault)));
            self.events
                .extend(gone.map(|why| WindowEvent::Gone(agent, why)));
        }
        Ok(())
    }
}

/// `agent`'s slices up to line `line`, over a stream of their own; the line is
/// certified when this returns.
///
/// # Errors
/// The exarchate cannot be reached or ends first, or `each` fails.
pub(crate) fn transcript(
    dial: &Dial<'_>,
    agent: AgentId,
    line: u64,
    mut each: impl FnMut(Commit) -> io::Result<()>,
) -> io::Result<()> {
    let (input, mut out) = dial()?;
    hello(&mut out, Token::mint()?, None);
    let mut input = BufReader::new(input);
    let greeting = greeting(&mut input)?;
    if greeting.written.commit < line {
        return Err(broken(
            "the exarchate was begun again, and its log has lost its last lines: a window opened \
             now shows what is left",
        ));
    }
    let mut certified = greeting.certified;
    send(&mut out, &FromWindow::Sync(line))?;
    out.flush()?;
    let mut ledger = Ledger::new();
    while ledger.written().commit < line || certified < line {
        match hear(&mut input)? {
            Some(Incoming::Line(bytes)) if ledger.written().commit < line => {
                for commit in ledger.read(&bytes, |_, _| {})? {
                    if commit.agent() == agent {
                        each(commit)?;
                    }
                }
            }
            Some(Incoming::Word(ToWindow::Certified(line))) => certified = line,
            Some(Incoming::Word(ToWindow::Ended {})) | None => {
                return Err(broken(format!(
                    "the exarchate ended before line {line} of its log was certified"
                )));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

impl TextUpdate {
    /// Make `text` what the exarchate has.
    fn apply(self, text: &mut String) -> io::Result<()> {
        if !text.is_char_boundary(self.keep) {
            return Err(broken(
                "the exarchate's unfinished text does not continue the window's",
            ));
        }
        text.truncate(self.keep);
        text.push_str(&self.add);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
