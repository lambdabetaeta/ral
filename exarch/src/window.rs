//! A window on a run: a fold of the run's log and a sender of acts, over a
//! stream of bytes. It asks the run nothing and reads no transcript.

mod present;
mod seen;
mod send;
pub(crate) mod serve;
pub(crate) mod words;

use crate::card::Card;
pub(crate) use crate::port::{Read, Rewrite};
use crate::provider::{Named, Pick};
use crate::record::{AgentId, Commit, Cursor, Ledger, Resumed, Token};
use seen::Seen;
use send::Acts;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use words::{Asking, Down, Greeting, LOG_LINE, Present, SHAPE, Up, Vitals, say};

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

/// The next of the stream, or `None` at its end.
fn hear(input: &mut impl BufRead) -> io::Result<Option<Heard>> {
    let mut line = Vec::new();
    if input.read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.starts_with(LOG_LINE) {
        return Ok(Some(Heard::Line(line)));
    }
    serde_json::from_slice(&line)
        .map(|word| Some(Heard::Word(word)))
        .map_err(|why| {
            broken(format!(
                "the run sent what is neither a line of its log nor a word: {why}"
            ))
        })
}

/// A new stream, greeted.
fn connect(dial: &Dial<'_>, window: Token) -> io::Result<(Input, Box<dyn Write + Send>, Greeting)> {
    let (input, mut out) = dial()?;
    say(
        &mut out,
        &Up::Hello {
            shape: SHAPE,
            window,
        },
    )?;
    out.flush()?;
    let mut input = BufReader::new(input);
    match hear(&mut input)? {
        Some(Heard::Word(Down::Greeting(greeting))) if greeting.shape == SHAPE => {
            Ok((input, out, greeting))
        }
        Some(Heard::Word(Down::Greeting(greeting))) => Err(broken(format!(
            "this window speaks shape {SHAPE} and the run shape {}: end the run and resume it \
             with this exarch, or attach with the one that started it",
            greeting.shape
        ))),
        Some(_) => Err(broken("the run did not begin with a greeting")),
        None => Err(broken("the run ended the stream without a greeting")),
    }
}

/// What a window has of one agent beyond its slices.
pub(crate) struct Now {
    /// The unfinished lines.
    pub(crate) answer: String,
    pub(crate) thought: String,
    pub(crate) vitals: Vitals,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a slice is handed on whole without an extra allocation"
)]
pub(crate) enum News {
    Born(AgentId),
    /// Between the slices from before the resume and those since.
    Resumed(AgentId, Resumed),
    Slice(Commit),
    /// Some agent's present changed.
    Present,
    Fault(AgentId, String),
    Gone(AgentId),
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

pub(crate) struct Window {
    seen: Seen,
    acts: Acts,
    card: Card,
    resumed: BTreeMap<AgentId, Resumed>,
    /// Where the log stood at the greeting.
    mark: Cursor,
    certified: Cursor,
    /// The run's clock at the greeting, and when that came.
    clock: (u64, Instant),
    born: BTreeSet<AgentId>,
    /// The slices of the agents not yet born here: each waits for its birth to
    /// be certified.
    held: BTreeMap<AgentId, Vec<Commit>>,
    now: BTreeMap<AgentId, Now>,
    news: VecDeque<News>,
    heard: Option<Receiver<io::Result<Heard>>>,
    /// Why the stream was lost; `None` while it holds or once the run is over.
    lost: Option<String>,
    reading: Option<JoinHandle<()>>,
}

/// Read the stream no faster than the window takes it.
fn read(mut input: Input, heard: &SyncSender<io::Result<Heard>>) {
    while let Some(next) = hear(&mut input).transpose() {
        let failed = next.is_err();
        if heard.send(next).is_err() || failed {
            return;
        }
    }
}

impl Window {
    /// Say hello on a new stream, and read the greeting.
    ///
    /// # Errors
    /// The run cannot be reached, or is of another shape.
    pub(crate) fn open(dial: &Dial<'_>) -> io::Result<Self> {
        let window = Token::mint()?;
        let (input, out, greeting) = connect(dial, window.clone())?;
        let (sender, heard) = mpsc::sync_channel(16);
        let reading = thread::Builder::new().spawn(move || read(input, &sender))?;
        Ok(Self {
            seen: Seen::new(),
            acts: Acts::new(window, greeting.life, out),
            card: greeting.card,
            resumed: greeting.resumed,
            mark: greeting.written,
            certified: Cursor::start(),
            clock: (greeting.now, Instant::now()),
            born: BTreeSet::new(),
            held: BTreeMap::new(),
            now: BTreeMap::new(),
            news: VecDeque::new(),
            heard: Some(heard),
            lost: None,
            reading: Some(reading),
        })
    }

    pub(crate) fn card(&self) -> &Card {
        &self.card
    }

    /// The next news, waiting for it. After the end it is the end again.
    pub(crate) fn wait(&mut self) -> News {
        loop {
            if let Some(news) = self.news.pop_front() {
                return news;
            }
            let Some(heard) = &self.heard else {
                return self.last_word();
            };
            let next = heard.recv().ok();
            self.take(next);
        }
    }

    /// The next news there is now.
    pub(crate) fn poll(&mut self) -> Option<News> {
        loop {
            if let Some(news) = self.news.pop_front() {
                return Some(news);
            }
            let next = match self.heard.as_ref()?.try_recv() {
                Ok(next) => Some(next),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            };
            self.take(next);
        }
    }

    /// [`Self::wait`] for a test, `None` once nothing has come for `limit`.
    #[cfg(test)]
    pub(crate) fn wait_within(&mut self, limit: std::time::Duration) -> Option<News> {
        loop {
            if let Some(news) = self.news.pop_front() {
                return Some(news);
            }
            let Some(heard) = &self.heard else {
                return Some(self.last_word());
            };
            let next = match heard.recv_timeout(limit) {
                Ok(next) => Some(next),
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
            };
            self.take(next);
        }
    }

    /// Past where the log stood at the greeting, with all of that handed out.
    pub(crate) fn caught_up(&self) -> bool {
        self.seen.written() >= self.mark
            && self.news.is_empty()
            && self
                .held
                .values()
                .all(|slices| slices[0].number() > self.mark.commit)
    }

    pub(crate) fn seen(&self) -> &Seen {
        &self.seen
    }

    /// Open, and not gone.
    pub(crate) fn lives(&self, agent: AgentId) -> bool {
        self.born.contains(&agent)
            && self.seen.is_open(agent)
            && self.now.get(&agent).is_none_or(|now| !now.vitals.gone)
    }

    pub(crate) fn present(&self, agent: AgentId) -> Option<&Now> {
        self.now.get(&agent)
    }

    /// The time by the run's clock.
    pub(crate) fn now(&self) -> u64 {
        let (then, at) = self.clock;
        then.saturating_add(u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    pub(crate) fn post(&mut self, agent: AgentId, text: String) {
        self.send(agent, Asking::Post(text));
    }

    pub(crate) fn read(&mut self, agent: AgentId, read: Read) {
        self.send(agent, Asking::Read(read));
    }

    pub(crate) fn rewrite(&mut self, agent: AgentId, rewrite: Rewrite) {
        self.send(agent, Asking::Rewrite(rewrite));
    }

    pub(crate) fn model(&mut self, agent: AgentId, pick: &Pick) {
        self.send(agent, Asking::Model(Named::of(pick)));
    }

    /// Take back the queued prompts.
    pub(crate) fn recall(&mut self, agent: AgentId) {
        let life = self.acts.life;
        self.send(agent, Asking::Recall { life });
    }

    /// Stop the job this window sees, if it sees one, and take the queued prompts back.
    pub(crate) fn stop(&mut self, agent: AgentId) {
        if let Some(job) = self.seen.job(agent) {
            let life = self.acts.life;
            self.send(agent, Asking::Stop { life, job });
        }
    }

    /// Whether a recall would take back a prompt of `agent`, though it be still
    /// on its way there, or words are on their way back.
    pub(crate) fn may_recall(&self, agent: AgentId) -> bool {
        !self.seen.recallable(agent).is_empty() || self.acts.moving(agent)
    }

    /// Whether a Stop or a recall of `agent` is still unsettled.
    #[cfg(test)]
    pub(crate) fn taking_back(&self, agent: AgentId) -> bool {
        self.acts.taking_back(agent)
    }

    pub(crate) fn certified(&self, line: u64) -> bool {
        line <= self.certified.commit
    }

    /// Ask that the log be certified through `line`; [`News::Certified`] answers.
    pub(crate) fn sync(&mut self, line: u64) {
        if !self.certified(line) {
            let _ = self.acts.say(&Up::Sync(line));
        }
    }

    pub(crate) fn quit(&mut self) {
        let life = self.acts.life;
        let _ = self.acts.say(&Up::Quit { life });
    }

    fn send(&mut self, agent: AgentId, deed: Asking) {
        self.news.extend(self.acts.act(agent, deed));
    }

    fn last_word(&self) -> News {
        self.lost.clone().map_or(News::Over, News::Lost)
    }

    fn end(&mut self, lost: Option<String>) {
        self.acts.hang_up();
        self.heard = None;
        self.lost = lost;
        self.news.push_back(self.last_word());
    }

    fn take(&mut self, next: Option<io::Result<Heard>>) {
        let taken = next
            .unwrap_or_else(|| Err(broken("the stream ended before the run was over")))
            .and_then(|heard| self.apply(heard));
        if let Err(why) = taken {
            self.end(Some(why.to_string()));
        }
    }

    fn apply(&mut self, heard: Heard) -> io::Result<()> {
        let word = match heard {
            Heard::Line(line) => return self.line(&line),
            Heard::Word(word) => word,
        };
        match word {
            Down::Present(present) => return self.hear_present(present),
            Down::Certified(to) => self.certify_to(to),
            Down::Declined { act, why } => self.news.extend(self.acts.declined(act, why)),
            Down::Trouble(trouble) => self.news.push_back(News::Trouble(trouble)),
            Down::Over {} => self.end(None),
            Down::Greeting(_) => return Err(broken("the run greeted twice")),
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8]) -> io::Result<()> {
        for commit in self.seen.read(line)? {
            self.acts.observe(&commit, self.certified.commit);
            if self.born.contains(&commit.agent()) {
                self.news.push_back(News::Slice(commit));
            } else {
                self.held.entry(commit.agent()).or_default().push(commit);
            }
        }
        // History opens no tab for a closed session.
        if self.seen.written() <= self.mark {
            let seen = &self.seen;
            self.held.retain(|&agent, _| seen.is_open(agent));
        }
        Ok(())
    }

    fn certify_to(&mut self, to: Cursor) {
        self.certified = to;
        if self.seen.written() >= self.mark {
            let due: Vec<_> = (self.held.iter())
                .filter(|(_, slices)| slices[0].number() <= to.commit)
                .map(|(&agent, _)| agent)
                .collect();
            for agent in due {
                if let Some(slices) = self.held.remove(&agent) {
                    self.announce_birth(agent, slices);
                }
            }
        }
        self.news.extend(self.acts.certified(to.commit));
        self.news.push_back(News::Certified);
    }

    /// Hand out `agent`'s birth and all that was held of it.
    fn announce_birth(&mut self, agent: AgentId, mut slices: Vec<Commit>) {
        let gone = self.now.get(&agent).is_some_and(|now| now.vitals.gone);
        // A root cut in memory before the window came.
        if gone && slices[0].number() <= self.mark.commit && self.seen.is_open(agent) {
            return;
        }
        let _ = self.born.insert(agent);
        self.news.push_back(News::Born(agent));
        let resumed = self.resumed.get(&agent).copied();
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

    fn announce(&mut self, agent: AgentId, fault: Option<String>, gone: bool) {
        self.news.push_back(News::Present);
        self.news
            .extend(fault.map(|fault| News::Fault(agent, fault)));
        self.news.extend(gone.then_some(News::Gone(agent)));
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
        let gone = vitals.gone && was.is_none_or(|was| !was.gone);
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

impl Drop for Window {
    fn drop(&mut self) {
        // Both ends go, so that the run and the reading thread each see it.
        self.acts.hang_up();
        self.heard = None;
        if let Some(reading) = self.reading.take() {
            // A panic there has already ended the news.
            drop(reading.join());
        }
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
    let (mut input, mut out, _) = connect(dial, Token::mint()?)?;
    say(&mut out, &Up::Sync(line))?;
    out.flush()?;
    let mut ledger = Ledger::new();
    let mut certified = 0;
    while ledger.written().commit < line || certified < line {
        match hear(&mut input)? {
            Some(Heard::Line(bytes)) if ledger.written().commit < line => {
                for commit in ledger.read(&bytes)? {
                    if commit.agent() == agent {
                        each(commit)?;
                    }
                }
            }
            Some(Heard::Word(Down::Certified(to))) => certified = to.commit,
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
