//! A window on a run: a fold of the run's log and a sender of acts, over a
//! stream of bytes. It asks the run nothing and reads no transcript.

#[cfg(unix)]
pub(crate) mod attach;
mod present;
mod seen;
mod send;
pub(crate) mod serve;
#[cfg(unix)]
pub(crate) mod socket;
#[cfg(unix)]
pub(crate) mod start;
pub(crate) mod words;

use crate::app::now_unix_ms;
use crate::card::Card;
use crate::failure::one_line;
use crate::host::Host;
pub use crate::port::{Read, Rewrite};
use crate::provider::{Named, Pick};
use crate::record::{AgentId, Commit, Cursor, Display, Ledger, Record, Resumed, Token};
use ral_core::own::OwnDir;
pub use seen::Seen;
use send::Acts;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
pub use words::Vitals;
use words::{About, Asking, Down, Greeting, LOG_LINE, Present, SHAPE, Up, say, shape_of};

/// One stream to a run: what it says, and where to speak.
pub(crate) type Ends = (Box<dyn io::Read + Send>, Box<dyn Write + Send>);
/// A new stream to the run.
pub(crate) type Dial<'a> = dyn Fn() -> io::Result<Ends> + 'a;
type Input = BufReader<Box<dyn io::Read + Send>>;

/// What the stream brings.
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
                "the run sent what is neither a line of its log nor a word: {}",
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
            "this window speaks shape {SHAPE} and the run shape {shape}: end the run and resume it \
             with this exarch, or attach with the one that started it"
        )));
    }
    match heard(line)? {
        Heard::Word(Down::Greeting(greeting)) => Ok(greeting),
        _ => Err(broken("the run did not begin with a greeting")),
    }
}

/// A new stream, greeted.
fn connect(dial: &Dial<'_>, window: Token) -> io::Result<(Input, Box<dyn Write + Send>, Greeting)> {
    let (input, mut out) = dial()?;
    let hello = Up::Hello {
        shape: SHAPE,
        window,
    };
    // A stream that is already gone says why when it is read.
    let _ = say(&mut out, &hello).and_then(|()| out.flush());
    let mut input = BufReader::new(input);
    let line = next_line(&mut input)?
        .ok_or_else(|| broken("the run ended the stream without a greeting"))?;
    Ok((input, out, greeted(line)?))
}

/// An unfinished text as the run said it last, less what the log has had of it since.
#[derive(Default)]
pub struct Unfinished {
    /// What the run sent, whole: `Grown::keep` counts into it.
    said: String,
    recorded: usize,
}

impl Unfinished {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.said[self.recorded..]
    }

    fn record(&mut self, line: &str) {
        let left = self.text();
        if left.starts_with(line) {
            self.recorded += line.len();
        } else if line.starts_with(left) {
            self.recorded = self.said.len();
        }
    }
}

/// What a window has of one agent beyond its slices.
pub struct Now {
    /// The unfinished lines.
    pub answer: Unfinished,
    pub thought: Unfinished,
    pub vitals: Vitals,
}

impl Now {
    fn record(&mut self, commit: &Commit) {
        for row in commit.records() {
            match row.value() {
                Record::Display(Display::Answer { text }) => self.answer.record(text),
                Record::Display(Display::Thinking { text }) => self.thought.record(text),
                _ => {}
            }
        }
    }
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
    acts: Acts,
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
    reading: Option<JoinHandle<()>>,
}

enum Stream {
    /// There is no run yet.
    None,
    Open(Receiver<io::Result<Heard>>),
    /// The run is over.
    Over,
    Lost(String),
}

/// Read the stream no faster than the window takes it.
fn read(mut input: Input, heard: SyncSender<io::Result<Heard>>, notify: impl Fn()) {
    while let Some(next) = hear(&mut input).transpose() {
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

impl Window {
    /// Say hello on a new stream, and read the greeting.
    ///
    /// # Errors
    /// The run cannot be reached, or is of another shape.
    pub(crate) fn open(dial: &Dial<'_>) -> io::Result<Self> {
        Self::noting(dial, || {})
    }

    /// [`Self::open`], calling `notify` whenever there is more to hear.
    fn noting(dial: &Dial<'_>, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let window = Token::mint()?;
        let (input, out, greeting) = connect(dial, window.clone())?;
        let (sender, heard) = mpsc::sync_channel(16);
        let reading = thread::Builder::new().spawn(move || read(input, sender, notify))?;
        let acts = Acts::new(window, Some(out));
        Ok(Self::on(greeting, acts, Stream::Open(heard), Some(reading)))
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
        let acts = Acts::new(Token::mint()?, None);
        Ok(Self::on(greeting, acts, Stream::None, None))
    }

    fn on(greeting: Greeting, acts: Acts, stream: Stream, reading: Option<JoinHandle<()>>) -> Self {
        Self {
            seen: Seen::new(),
            acts,
            greeting,
            greeted: Instant::now(),
            certified: 0,
            born: BTreeSet::new(),
            held: BTreeMap::new(),
            now: BTreeMap::new(),
            news: VecDeque::new(),
            stream,
            reading,
        }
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
                    Err(broken("the stream ended before the run was over"))
                }
            };
            if let Err(why) = heard.and_then(|heard| self.apply(heard)) {
                self.end(Stream::Lost(why.to_string()));
            }
        }
    }

    /// Past where the log stood at the greeting, with all of that handed out.
    pub(crate) fn caught_up(&self) -> bool {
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
        self.send(agent, Asking::Post(text));
    }

    pub(crate) fn read(&mut self, agent: AgentId, read: Read) {
        self.send(agent, Asking::Read(read));
    }

    pub fn rewrite(&mut self, agent: AgentId, rewrite: Rewrite) {
        self.send(agent, Asking::Rewrite(rewrite));
    }

    pub fn model(&mut self, agent: AgentId, pick: &Pick) {
        self.send(agent, Asking::Model(Named::of(pick)));
    }

    /// Take back the queued prompts.
    pub fn recall(&mut self, agent: AgentId) {
        self.send(agent, Asking::Recall);
    }

    /// Stop the job this window sees, if it sees one, and take the queued prompts back.
    pub fn stop(&mut self, agent: AgentId) {
        if let Some(job) = self.seen.job(agent) {
            self.send(agent, Asking::Stop(job));
        }
    }

    /// The human prompts of `agent` that wait, those still on their way to it last.
    #[must_use]
    pub fn waiting(&self, agent: AgentId) -> Vec<String> {
        let mut waiting = self.seen.recallable(agent);
        waiting.extend(self.acts.on_their_way(agent).map(str::to_owned));
        waiting
    }

    /// Whether a post, a rewind, a Stop or a recall of `agent` is not settled yet.
    #[must_use]
    pub fn moving(&self, agent: AgentId) -> bool {
        self.acts.moving(agent) || self.acts.rewinding(agent)
    }

    /// Whether a rewind of `agent` is neither taken up nor refused yet.
    #[must_use]
    pub fn rewinding(&self, agent: AgentId) -> bool {
        self.seen.rewinding(agent) || self.acts.rewinding(agent)
    }

    /// Whether a recall would take back a prompt of `agent`, though it be still
    /// on its way there, or words are on their way back.
    pub(crate) fn may_recall(&self, agent: AgentId) -> bool {
        !self.seen.recallable(agent).is_empty() || self.acts.moving(agent)
    }

    /// What this window sent and has not seen settled.
    pub(crate) fn unsettled(&self) -> Vec<String> {
        self.acts.unsettled()
    }

    /// Whether a Stop or a recall of `agent` is still unsettled.
    #[cfg(test)]
    pub(crate) fn taking_back(&self, agent: AgentId) -> bool {
        self.acts.taking_back(agent)
    }

    pub fn certified(&self, line: u64) -> bool {
        line <= self.certified
    }

    /// Ask that the log be certified through `line`; [`News::Certified`] answers.
    pub fn sync(&mut self, line: u64) {
        if !self.certified(line) {
            let _ = self.acts.say(&Up::Sync(line));
        }
    }

    /// Of a window whose run is over: words taken back by a line that was never certified.
    #[must_use]
    pub fn into_uncertified(mut self) -> Vec<String> {
        self.acts.uncertified()
    }

    pub fn quit(&mut self) {
        let _ = self.acts.say(&Up::Quit {});
    }

    fn send(&mut self, agent: AgentId, deed: Asking) {
        self.news.extend(self.acts.act(agent, deed));
    }

    fn end(&mut self, stream: Stream) {
        self.acts.hang_up();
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
            Down::Declined { act, why } => self.news.extend(self.acts.declined(act, why)),
            Down::Trouble(trouble) => self.news.push_back(News::Trouble(trouble)),
            Down::Over {} => self.end(Stream::Over),
            Down::Greeting(_) => return Err(broken("the run greeted twice")),
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8]) -> io::Result<()> {
        let acts = &mut self.acts;
        let commits = self.seen.read(line, |before, commits| {
            for commit in commits {
                acts.observe(before, commit);
            }
        })?;
        for commit in commits {
            if let Some(now) = self.now.get_mut(&commit.agent()) {
                now.record(&commit);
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
        self.news.extend(self.acts.certified(line));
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
            answer: Unfinished::default(),
            thought: Unfinished::default(),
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

impl Drop for Window {
    fn drop(&mut self) {
        // Both ends go, so that the run and the reading thread each see it.
        self.end(Stream::Over);
        if let Some(reading) = self.reading.take() {
            // A panic there has already ended the news.
            drop(reading.join());
        }
    }
}

/// A window on the run of `host`, for as long as `body` runs. A model switch
/// that lands is saved in `project`.
///
/// `body` must drop it, or have it dropped, before it returns. `notify` is called by the window's
/// reading thread whenever there is more to hear, and at the end; it must not
/// wait for the thread that holds the window.
///
/// # Errors
/// The window cannot open.
pub fn over(
    host: &Host,
    project: OwnDir,
    notify: impl Fn() + Send + 'static,
    body: impl FnOnce(Window),
) -> io::Result<()> {
    let about = About {
        folder: String::new(),
        card: Card(Vec::new()),
        resumed: host.resumed().clone(),
    };
    let save = serve::saving_in(Ok(project));
    let hub = serve::Hub::new(host.port(), Arc::clone(host.bureau()), about, save);
    hub.host(host.feed(), |dial| Window::noting(dial, notify).map(body))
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
    let (mut input, mut out, _) = connect(dial, Token::mint()?)?;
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
    fn apply(self, unfinished: &mut Unfinished) -> io::Result<()> {
        unfinished.recorded = 0;
        let text = &mut unfinished.said;
        if !text.is_char_boundary(self.keep) {
            return Err(broken(
                "the run's unfinished line does not continue the window's",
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
