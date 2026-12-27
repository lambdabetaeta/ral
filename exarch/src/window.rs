//! A window on a run: a fold of the run's log and a sender of actions, over a
//! stream of bytes. It asks the run nothing and reads no transcript.

pub(crate) mod attach;
pub(crate) mod found;
pub use attach::{dissolve, reopen};
pub use found::begin;
mod present;
#[cfg(any(test, feature = "test-util"))]
mod scripted;
mod seen;
mod send;
pub(crate) mod serve;
pub(crate) mod socket;
pub(crate) mod words;

use crate::app::now_unix_ms;
use crate::failure::one_line;
pub use crate::port::{ContextRead, ContextRewrite};
pub use crate::provider::Named;
use crate::record::{AgentId, Commit, Cursor, FolderChange, Ledger, Resumed, Token, Verb};
#[cfg(any(test, feature = "test-util"))]
pub use scripted::scripted;
pub use seen::Seen;
use send::ActionSender;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
pub use words::Vitals;
use words::{About, Down, Greeting, LOG_LINE, Present, SHAPE, SentAction, Up, say, shape_of};

/// One stream to a run: what it says, and where to speak.
pub type Ends = (Box<dyn io::Read + Send>, Box<dyn Write + Send>);
/// A new stream to the run.
pub(crate) type Dial<'a> = dyn Fn() -> io::Result<Ends> + 'a;
type Input = BufReader<Box<dyn io::Read + Send>>;

/// The reader delivers log lines, protocol messages and stream errors.
enum Heard {
    Line(Vec<u8>),
    Word(Down),
}

fn broken(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// The next line of the stream, its end included, or `None` where there is none.
fn next_line(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    Ok((input.read_until(b'\n', &mut line)? > 0).then_some(line))
}

fn heard(line: Vec<u8>) -> io::Result<Heard> {
    if line.starts_with(LOG_LINE) {
        return Ok(Heard::Line(line));
    }
    serde_json::from_slice(&line)
        .map(Heard::Word)
        .map_err(|why| {
            broken(format!(
                "the exarchate sent what is neither a line of its log nor a word: {}",
                one_line(&why.to_string())
            ))
        })
}

/// The next of the stream, or `None` at its end.
fn hear(input: &mut impl BufRead) -> io::Result<Option<Heard>> {
    next_line(input)?.map(heard).transpose()
}

/// The greeting in the first line that a run says.
fn greeted(line: Vec<u8>) -> io::Result<Greeting> {
    if let Some(shape) = shape_of(&line)
        && shape != SHAPE
    {
        return Err(broken(format!(
            "it was begun by another version of this program, which alone can open or end it. Once \
             it has ended, by itself or by that version, this one can open it again (shape {shape}, \
             here {SHAPE})"
        )));
    }
    match heard(line)? {
        Heard::Word(Down::Greeting(greeting)) => Ok(greeting),
        _ => Err(broken("the exarchate did not begin with a greeting")),
    }
}

fn hello(out: &mut impl Write, window: Token) {
    let hello = Up::Hello {
        shape: SHAPE,
        window,
    };
    // A stream that is already gone says why when it is read.
    let _ = say(out, &hello).and_then(|()| out.flush());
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

/// This holds an agent's state beyond the log slices.
pub struct Now {
    /// The unfinished texts, as the run said them last.
    pub answer: String,
    pub thought: String,
    pub vitals: Vitals,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a slice is handed on whole without an extra allocation"
)]
pub enum News {
    Born(AgentId),
    /// Between the slices from before the resume and those since.
    Resumed(AgentId, Resumed),
    Slice(Commit),
    /// Some agent's present changed.
    Present,
    Fault(AgentId, String),
    /// It has ended, with what went wrong in that.
    Gone(AgentId, Vec<String>),
    /// Words that left the queue untaken; `lost` if nobody asked for them.
    Back {
        agent: AgentId,
        texts: Vec<String>,
        lost: bool,
    },
    Declined {
        agent: AgentId,
        why: String,
        back: Option<String>,
    },
    Certified,
    Trouble(String),
    Over,
    Lost(String),
}

pub struct Window {
    seen: Seen,
    actions: ActionSender,
    greeting: Greeting,
    greeted: Instant,
    /// The log is certified through this line.
    certified: u64,
    born: BTreeSet<AgentId>,
    /// The slices of the agents not yet born here: each waits for its birth to
    /// be certified.
    held: BTreeMap<AgentId, Vec<Commit>>,
    now: BTreeMap<AgentId, Now>,
    news: VecDeque<News>,
    stream: Stream,
}

enum Stream {
    /// There is no run yet.
    None,
    Open(Receiver<io::Result<Heard>>),
    /// The run is over.
    Over,
    Lost(String),
}

/// Read the stream, from its greeting on, no faster than the window takes it.
fn read(mut input: Input, heard: SyncSender<io::Result<Heard>>, notify: impl Fn()) {
    let greeting = greeting(&mut input).map(|greeting| Heard::Word(Down::Greeting(greeting)));
    let rest = std::iter::from_fn(|| hear(&mut input).transpose());
    for next in std::iter::once(greeting).chain(rest) {
        let failed = next.is_err();
        if heard.send(next).is_err() || failed {
            break;
        }
        notify();
    }
    // The end is to be heard when it is told of.
    drop(heard);
    notify();
}

/// A stream that is not greeted yet, and so no window. To drop it is to give up what it founds.
pub struct Opening {
    actions: ActionSender,
    heard: Receiver<io::Result<Heard>>,
}

impl Opening {
    /// Say hello on `ends`, and call `notify` whenever there is more to hear, the greeting first.
    ///
    /// # Errors
    /// The system gives no thread or no random name.
    pub fn on((input, mut out): Ends, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let window = Token::mint()?;
        hello(&mut out, window.clone());
        let (sender, heard) = mpsc::sync_channel(16);
        let input = BufReader::new(input);
        // Nobody waits for it: on Windows a shutdown wakes no read, so a run that hangs keeps it.
        let _reading = thread::Builder::new().spawn(move || read(input, sender, notify))?;
        let actions = ActionSender::new(window, Some(out));
        Ok(Self { actions, heard })
    }

    /// The window, or why there is none; this again while neither is known.
    ///
    /// # Errors
    /// It is not greeted yet.
    pub fn poll(self: Box<Self>) -> Result<io::Result<Window>, Box<Self>> {
        match self.heard.try_recv() {
            Err(TryRecvError::Empty) => Err(self),
            first => Ok(self.window(first.ok())),
        }
    }

    fn window(self, first: Option<io::Result<Heard>>) -> io::Result<Window> {
        match first.transpose()? {
            Some(Heard::Word(Down::Greeting(greeting))) => Ok(Window::new(
                greeting,
                self.actions,
                Stream::Open(self.heard),
            )),
            _ => Err(broken("the exarchate did not begin with a greeting")),
        }
    }
}

impl Window {
    /// Say hello on a new stream, and read the greeting.
    ///
    /// # Errors
    /// The run cannot be reached, or is of another shape.
    pub(crate) fn open(dial: &Dial<'_>) -> io::Result<Self> {
        Self::on(dial()?, || {})
    }

    /// Say hello on `ends` and wait for the greeting; for the rest as [`Opening::on`].
    pub(crate) fn on(ends: Ends, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let opening = Opening::on(ends, notify)?;
        let first = opening.heard.recv().ok();
        opening.window(first)
    }

    /// A window before there is a run: it has seen nothing and hears nothing.
    ///
    /// # Errors
    /// The system gives no random name.
    pub(crate) fn before(about: About) -> io::Result<Self> {
        let greeting = Greeting {
            shape: SHAPE,
            now: now_unix_ms(),
            about,
            session: None,
            written: Cursor::start(),
        };
        let actions = ActionSender::new(Token::mint()?, None);
        Ok(Self::new(greeting, actions, Stream::None))
    }

    fn new(greeting: Greeting, actions: ActionSender, stream: Stream) -> Self {
        Self {
            seen: Seen::new(),
            actions,
            greeting,
            greeted: Instant::now(),
            certified: 0,
            born: BTreeSet::new(),
            held: BTreeMap::new(),
            now: BTreeMap::new(),
            news: VecDeque::new(),
            stream,
        }
    }

    /// Whether there is an exarchate, and not only a window before one.
    pub(crate) fn founded(&self) -> bool {
        !matches!(self.stream, Stream::None)
    }

    pub(crate) fn into_seen(self) -> Seen {
        self.seen
    }

    /// The exarchate's own folder, which holds its log.
    pub fn run(&self) -> &str {
        &self.greeting.about.run
    }

    pub(crate) fn about(&self) -> &About {
        &self.greeting.about
    }

    /// The next news, waiting for it. After the end it is the end again.
    pub(crate) fn wait(&mut self) -> News {
        self.within(Duration::MAX).expect("a wait with no end")
    }

    /// The next news, or `None` once nothing has come for `limit`.
    pub fn within(&mut self, limit: Duration) -> Option<News> {
        loop {
            if let Some(news) = self.news.pop_front() {
                return Some(news);
            }
            let next = match &self.stream {
                Stream::None => return None,
                Stream::Open(heard) => heard.recv_timeout(limit),
                Stream::Over => return Some(News::Over),
                Stream::Lost(why) => return Some(News::Lost(why.clone())),
            };
            let heard = match next {
                Ok(heard) => heard,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    Err(broken("the stream ended before the exarchate was over"))
                }
            };
            if let Err(why) = heard.and_then(|heard| self.apply(heard)) {
                self.end(Stream::Lost(why.to_string()));
            }
        }
    }

    /// Past where the log stood at the greeting, with all of that handed out.
    pub fn caught_up(&self) -> bool {
        self.seen.written() >= self.greeting.written
            && self.news.is_empty()
            && self
                .held
                .values()
                .all(|slices| slices[0].number() > self.greeting.written.commit)
    }

    pub fn seen(&self) -> &Seen {
        &self.seen
    }

    /// Open, and not gone.
    pub fn lives(&self, agent: AgentId) -> bool {
        self.born.contains(&agent)
            && self.seen.is_open(agent)
            && self
                .now
                .get(&agent)
                .is_none_or(|now| now.vitals.gone.is_none())
    }

    pub fn present(&self, agent: AgentId) -> Option<&Now> {
        self.now.get(&agent)
    }

    /// The time by the run's clock.
    pub(crate) fn now(&self) -> u64 {
        let since = u64::try_from(self.greeted.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.greeting.now.saturating_add(since)
    }

    pub fn post(&mut self, agent: AgentId, text: String) {
        self.send(agent, SentAction::Post(text));
    }

    pub(crate) fn read(&mut self, agent: AgentId, read: ContextRead) {
        self.send(agent, SentAction::ContextRead(read));
    }

    pub fn rewrite(&mut self, agent: AgentId, rewrite: ContextRewrite) {
        self.send(agent, SentAction::ContextRewrite(rewrite));
    }

    pub fn model(&mut self, agent: AgentId, named: Named) {
        self.send(agent, SentAction::Model(named));
    }

    /// [`Control::Briefed`](crate::record::Control::Briefed) says what came of it.
    pub fn folder(&mut self, agent: AgentId, change: FolderChange) {
        self.send(agent, SentAction::Folder(change));
    }

    /// Whether `commit` takes up what this window asked.
    #[must_use]
    pub fn asked(&self, commit: &Commit) -> bool {
        self.actions.asked(commit)
    }

    /// Take back the queued prompts.
    pub fn recall(&mut self, agent: AgentId) {
        self.send(agent, SentAction::Recall);
    }

    /// Stop the job this window sees, if it sees one, and take the queued prompts back.
    pub fn stop(&mut self, agent: AgentId) {
        if let Some(job) = self.seen.job(agent) {
            self.send(agent, SentAction::Stop(job));
        }
    }

    /// The human prompts of `agent` that wait, those still on their way to it last.
    #[must_use]
    pub fn waiting(&self, agent: AgentId) -> Vec<String> {
        let mut waiting = self.seen.recallable(agent);
        waiting.extend(self.actions.on_their_way(agent).map(str::to_owned));
        waiting
    }

    /// Whether a post, a rewind, a Stop or a recall of `agent` is not settled yet.
    #[must_use]
    pub fn moving(&self, agent: AgentId) -> bool {
        self.actions.moving(agent) || self.actions.rewinding(agent)
    }

    /// Whether a rewind of `agent` is neither taken up nor refused yet.
    #[must_use]
    pub fn rewinding(&self, agent: AgentId) -> bool {
        let rewind = |verb: &Verb| matches!(verb, Verb::Rewind(_));
        self.seen.waits(agent, rewind) || self.actions.rewinding(agent)
    }

    /// Whether a recall would take back a prompt of `agent`, though it be still
    /// on its way there, or words are on their way back.
    pub(crate) fn may_recall(&self, agent: AgentId) -> bool {
        !self.seen.recallable(agent).is_empty() || self.actions.moving(agent)
    }

    /// Return unsettled actions and text still due back to this window.
    #[must_use]
    pub fn unsettled(&self) -> Vec<String> {
        self.actions.unsettled()
    }

    /// Whether a Stop or a recall of `agent` is still unsettled.
    #[cfg(test)]
    pub(crate) fn taking_back(&self, agent: AgentId) -> bool {
        self.actions.taking_back(agent)
    }

    pub fn certified(&self, line: u64) -> bool {
        line <= self.certified
    }

    /// Ask that the log be certified through `line`; [`News::Certified`] answers.
    pub fn sync(&mut self, line: u64) {
        if !self.certified(line) {
            let _ = self.actions.say(&Up::Sync(line));
        }
    }

    /// Of a window whose run is over: words taken back by a line that was never certified.
    #[must_use]
    pub fn into_uncertified(mut self) -> Vec<String> {
        self.actions.uncertified()
    }

    /// Have the exarchate read the accounts anew; `gone` is used no more from now on.
    pub fn accounts(&mut self, gone: Option<String>) {
        let _ = self.actions.say(&Up::Accounts { gone });
    }

    pub fn quit(&mut self) {
        let _ = self.actions.say(&Up::Quit {});
    }

    fn send(&mut self, agent: AgentId, action: SentAction) {
        self.news.extend(self.actions.act(agent, action));
    }

    fn end(&mut self, stream: Stream) {
        self.actions.hang_up();
        self.stream = stream;
    }

    fn apply(&mut self, heard: Heard) -> io::Result<()> {
        let word = match heard {
            Heard::Line(line) => return self.line(&line),
            Heard::Word(word) => word,
        };
        match word {
            Down::Present(present) => return self.hear_present(present),
            Down::Certified(line) => self.certify_to(line),
            Down::Declined { action, why } => self.news.extend(self.actions.declined(action, why)),
            Down::Trouble(trouble) => self.news.push_back(News::Trouble(trouble)),
            Down::Over {} => self.end(Stream::Over),
            Down::Greeting(_) => return Err(broken("the run greeted twice")),
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8]) -> io::Result<()> {
        let actions = &mut self.actions;
        let commits = self.seen.read(line, |before, commits| {
            for commit in commits {
                actions.observe(before, commit);
            }
        })?;
        for commit in commits {
            if commit.answers()
                && let Some(now) = self.now.get_mut(&commit.agent())
            {
                now.answer.clear();
                now.thought.clear();
            }
            if self.born.contains(&commit.agent()) {
                self.news.push_back(News::Slice(commit));
            } else {
                self.held.entry(commit.agent()).or_default().push(commit);
            }
        }
        // History opens no tab for a closed session.
        if self.seen.written() <= self.greeting.written {
            let seen = &self.seen;
            self.held.retain(|&agent, _| seen.is_open(agent));
        }
        Ok(())
    }

    fn certify_to(&mut self, line: u64) {
        self.certified = line;
        if self.seen.written() >= self.greeting.written {
            let due = (self.held).extract_if(.., |_, slices| slices[0].number() <= line);
            for (agent, slices) in due.collect::<Vec<_>>() {
                self.announce_birth(agent, slices);
            }
        }
        self.news.extend(self.actions.certified(line));
        self.news.push_back(News::Certified);
    }

    /// Hand out `agent`'s birth and all that was held of it.
    fn announce_birth(&mut self, agent: AgentId, mut slices: Vec<Commit>) {
        let gone = self.now.get(&agent).and_then(|now| now.vitals.gone.clone());
        // A root cut in memory before the window came.
        if gone.is_some()
            && slices[0].number() <= self.greeting.written.commit
            && self.seen.is_open(agent)
        {
            return;
        }
        let _ = self.born.insert(agent);
        self.news.push_back(News::Born(agent));
        let resumed = self.greeting.about.resumed.get(&agent).copied();
        let since = resumed.map_or_else(Vec::new, |resumed| {
            let before = slices.partition_point(|slice| slice.bytes().end <= resumed.bytes);
            slices.split_off(before)
        });
        self.news.extend(slices.into_iter().map(News::Slice));
        if let Some(resumed) = resumed {
            self.news.push_back(News::Resumed(agent, resumed));
            self.news.extend(since.into_iter().map(News::Slice));
        }
        if let Some(now) = self.now.get(&agent) {
            let fault = now.vitals.fault.clone();
            self.announce(agent, fault, gone);
        }
    }

    fn announce(&mut self, agent: AgentId, fault: Option<String>, gone: Option<Vec<String>>) {
        self.news.push_back(News::Present);
        self.news
            .extend(fault.map(|fault| News::Fault(agent, fault)));
        self.news.extend(gone.map(|why| News::Gone(agent, why)));
    }

    fn hear_present(&mut self, present: Present) -> io::Result<()> {
        let Present {
            agent,
            answer,
            thought,
            vitals,
        } = present;
        let was = self.now.get(&agent).map(|now| &now.vitals);
        let fault = (vitals.fault.clone())
            .filter(|fault| was.is_none_or(|was| was.fault.as_ref() != Some(fault)));
        let gone = (vitals.gone.clone()).filter(|_| was.is_none_or(|was| was.gone.is_none()));
        let now = self.now.entry(agent).or_insert_with(|| Now {
            answer: String::new(),
            thought: String::new(),
            vitals: vitals.clone(),
        });
        answer.apply(&mut now.answer)?;
        thought.apply(&mut now.thought)?;
        now.vitals = vitals;
        if self.born.contains(&agent) {
            self.announce(agent, fault, gone);
        }
        Ok(())
    }
}

/// `agent`'s slices up to line `line`, over a stream of their own; the line is
/// certified when this returns.
///
/// # Errors
/// The run cannot be reached or ends first, or `each` fails.
pub(crate) fn transcript(
    dial: &Dial<'_>,
    agent: AgentId,
    line: u64,
    mut each: impl FnMut(Commit) -> io::Result<()>,
) -> io::Result<()> {
    let (input, mut out) = dial()?;
    hello(&mut out, Token::mint()?);
    let mut input = BufReader::new(input);
    let _ = greeting(&mut input)?;
    say(&mut out, &Up::Sync(line))?;
    out.flush()?;
    let mut ledger = Ledger::new();
    let mut certified = 0;
    while ledger.written().commit < line || certified < line {
        match hear(&mut input)? {
            Some(Heard::Line(bytes)) if ledger.written().commit < line => {
                for commit in ledger.read(&bytes, |_, _| {})? {
                    if commit.agent() == agent {
                        each(commit)?;
                    }
                }
            }
            Some(Heard::Word(Down::Certified(line))) => certified = line,
            Some(Heard::Word(Down::Over {})) | None => {
                return Err(broken(format!(
                    "the run ended before line {line} of its log was certified"
                )));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

impl words::Grown {
    /// Make `text` what the run has.
    fn apply(self, text: &mut String) -> io::Result<()> {
        if !text.is_char_boundary(self.keep) {
            return Err(broken(
                "the run's unfinished text does not continue the window's",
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
