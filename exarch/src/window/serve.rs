//! The hub: the host's feed followed into the present of each agent, and each
//! window told what it has not yet been told. Its lock is held to look, never
//! while the log is read or a stream written, so a window that does not read
//! costs its own marks alone.

use super::present::{self, Presents};
use super::words::{Act, Asking, Down, Greeting, SHAPE, Up, say};
use super::{Dial, Ends};
use crate::app::now_unix_ms;
use crate::card::Card;
use crate::port::{Asked, BusReceiver, Command, Deed, Port, Reach, Signal};
use crate::provider::{Bureau, state};
use crate::record::{AgentId, Commit, Cursor, Record, Resumed, Token};
use ral_core::own::OwnDir;
use ral_core::sync::{CondvarExt as _, LockExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::{mem, thread};

pub(crate) struct Hub {
    port: Port,
    bureau: Arc<Bureau>,
    card: Card,
    resumed: BTreeMap<AgentId, Resumed>,
    /// Where a switched model is saved.
    project: Result<OwnDir, String>,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    reach: Reach,
    presents: Presents,
    roots: BTreeSet<AgentId>,
    troubles: Vec<String>,
    /// The windows being served, by number.
    seats: BTreeMap<u64, Seat>,
    seated: u64,
    /// Every root has died.
    over: bool,
    /// Serving is ending.
    closing: bool,
}

/// What a window's reader leaves for its writer.
#[derive(Default)]
struct Seat {
    declined: Vec<(u64, String)>,
    /// Why the run stopped listening to it.
    refused: Option<String>,
    gone: bool,
}

/// How far one window has been told.
struct Told {
    /// Bytes of the log written to it.
    sent: u64,
    reach: Reach,
    presents: present::Told,
    troubles: usize,
    /// The line certified for the last word once the run was over, 0 if it
    /// could not be.
    final_line: Option<u64>,
}

impl Told {
    /// `troubles` are from before the window came.
    fn new(troubles: usize) -> Self {
        Self {
            sent: 0,
            reach: Reach {
                written: Cursor::start(),
                certified: Cursor::start(),
            },
            presents: present::Told::default(),
            troubles,
            final_line: None,
        }
    }
}

/// Marks a window gone, also if its thread panics.
struct Leaving<'a>(&'a Hub, u64);

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        self.0.seat(self.1, |seat| seat.gone = true);
    }
}

/// Ends serving, also if a thread panics.
struct Closing<'a>(&'a Hub);

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.0.change(|state| state.closing = true);
        // The follower waits on the feed.
        self.0.port.retell();
    }
}

impl Hub {
    pub(crate) fn new(
        port: Port,
        bureau: Arc<Bureau>,
        card: Card,
        resumed: BTreeMap<AgentId, Resumed>,
        project: Result<OwnDir, String>,
    ) -> Self {
        let state = State {
            reach: port.reach(),
            presents: Presents::default(),
            roots: BTreeSet::new(),
            troubles: Vec::new(),
            seats: BTreeMap::new(),
            seated: 0,
            over: false,
            closing: false,
        };
        Self {
            port,
            bureau,
            card,
            resumed,
            project,
            state: Mutex::new(state),
            changed: Condvar::new(),
        }
    }

    /// Follow `feed`, and serve every stream dialled, while `body` runs. It
    /// must drop its windows before it returns: serving ends when they are
    /// gone.
    pub(crate) fn host<T>(&self, feed: &BusReceiver, body: impl FnOnce(&Dial<'_>) -> T) -> T {
        thread::scope(|scope| {
            let _follower = scope.spawn(|| self.follow(feed));
            let _closing = Closing(self);
            body(&|| -> io::Result<Ends> {
                let (from_window, to_run) = io::pipe()?;
                let (from_run, to_window) = io::pipe()?;
                // A window learns of a failure here by the end of its stream.
                let _window = thread::Builder::new()
                    .spawn_scoped(scope, move || drop(self.serve(from_window, to_window)))?;
                Ok((Box::new(from_run), Box::new(to_run)))
            })
        })
    }

    /// The bytes of unfinished lines that the hub holds.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.state().presents.kept()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock_ignore_poison()
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let changed = change(&mut self.state());
        self.changed.notify_all();
        changed
    }

    fn seat(&self, seat: u64, change: impl FnOnce(&mut Seat)) {
        self.change(|state| {
            if let Some(seat) = state.seats.get_mut(&seat) {
                change(seat);
            }
        });
    }

    fn follow(&self, feed: &BusReceiver) {
        let _closing = Closing(self);
        loop {
            let next = feed.try_recv().or_else(|_| {
                // Nothing is queued, so every birth has been heard.
                self.settle();
                feed.recv()
            });
            let Ok(signal) = next else { return };
            if self.state().closing {
                return;
            }
            self.hear(signal);
        }
    }

    fn settle(&self) {
        let mut state = self.state();
        let gone = |&id: &AgentId| state.presents.gone(id);
        if !state.over && !state.roots.is_empty() && state.roots.iter().all(gone) {
            state.over = true;
            drop(state);
            self.changed.notify_all();
        }
    }

    fn hear(&self, signal: Signal) {
        match signal {
            Signal::Commit(commits) => {
                for commit in &commits {
                    self.save_switch(commit);
                }
                let line = &commits.first;
                let written = Cursor {
                    commit: line.number(),
                    end: line.bytes().end,
                };
                self.change(|state| state.reach.written = state.reach.written.max(written));
            }
            Signal::Born(id, born) => self.change(|state| {
                if born.parent.is_none() {
                    let _ = state.roots.insert(id);
                }
                state.presents.born(id, now_unix_ms());
            }),
            Signal::Transient(id, transient) => {
                self.change(|state| state.presents.hear(id, transient, now_unix_ms()));
            }
            Signal::Log(reach) => self.change(|state| state.reach = state.reach.join(reach)),
        }
    }

    /// A switch that landed is the model the next launch opens on, once certified.
    fn save_switch(&self, commit: &Commit) {
        for record in commit.records() {
            let Record::Control(control) = record.value() else {
                continue;
            };
            let Some(switched) = control.switched_to() else {
                continue;
            };
            let saved = self
                .port
                .certify(commit.number())
                .map_err(|why| why.to_string())
                .and_then(|()| self.project.as_ref().map_err(Clone::clone))
                .and_then(|project| state::save(project, &switched));
            if let Err(why) = saved {
                let trouble = format!(
                    "the choice of {} is not saved, so the next launch opens on the one before: {why}",
                    switched.model
                );
                self.change(|state| state.troubles.push(trouble));
            }
        }
    }

    /// Serve one window over `input` and `output`, until the run is over or
    /// the window has gone.
    ///
    /// # Errors
    /// The window did not say hello, or the log or `output` failed.
    pub(crate) fn serve(
        &self,
        input: impl Read + Send,
        output: impl Write + Send,
    ) -> io::Result<()> {
        let mut input = BufReader::new(input);
        let mut output = BufWriter::new(output);
        let Some(Up::Hello { shape, window }) = read_up(&mut input)? else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a window must say hello before anything else",
            ));
        };
        let (greeting, troubles) = self.greeting();
        say(&mut output, &Down::Greeting(greeting))?;
        output.flush()?;
        if shape != SHAPE {
            // The greeting bears this run's number, and the window says both.
            return Ok(());
        }
        let seat = self.change(|state| {
            state.seated += 1;
            let _ = state.seats.insert(state.seated, Seat::default());
            state.seated
        });
        // Certification has a thread of its own, so that a Stop waits for no sync.
        let (lines, certify) = mpsc::channel();
        let told = thread::scope(|scope| {
            let _reader = scope.spawn(move || {
                let _leaving = Leaving(self, seat);
                if let Err(why) = self.obey(seat, &window, input, &lines) {
                    self.seat(seat, |mine| mine.refused = Some(why));
                }
            });
            let _certifier = scope.spawn(move || {
                let _leaving = Leaving(self, seat);
                for line in certify {
                    // A failed sync fails the run, and each root's fault says why.
                    drop(self.port.certify(line));
                }
            });
            self.tell(seat, troubles, output)
        });
        self.change(|state| state.seats.remove(&seat));
        told
    }

    fn greeting(&self) -> (Greeting, usize) {
        let state = self.state();
        let greeting = Greeting {
            shape: SHAPE,
            life: self.port.life(),
            now: now_unix_ms(),
            card: self.card.clone(),
            resumed: self.resumed.clone(),
            written: state.reach.written,
        };
        (greeting, state.troubles.len())
    }

    /// Do what the window asks until it has no more to say.
    fn obey(
        &self,
        seat: u64,
        window: &Token,
        mut input: impl BufRead,
        certify: &Sender<u64>,
    ) -> Result<(), String> {
        while let Some(word) = read_up(&mut input).map_err(|why| why.to_string())? {
            match word {
                Up::Hello { .. } => return Err("the window said hello twice".into()),
                Up::Act(Act {
                    number,
                    agent,
                    deed,
                }) => {
                    let asked = Asked {
                        window: window.clone(),
                        act: number,
                    };
                    match self.act(asked, agent, deed) {
                        // The certifier outlives every sender.
                        Ok(Some(line)) => {
                            let _ = certify.send(line);
                        }
                        Ok(None) => {}
                        Err(why) => self.seat(seat, |mine| mine.declined.push((number, why))),
                    }
                }
                Up::Sync(line) => {
                    let _ = certify.send(line);
                }
                Up::Quit { life } => {
                    if life == self.port.life() {
                        self.port.end_run();
                    }
                }
            }
        }
        Ok(())
    }

    fn act(&self, asked: Asked, agent: AgentId, deed: Asking) -> Result<Option<u64>, String> {
        let deed = match deed {
            Asking::Post(text) => Deed::Post(text),
            Asking::Read(read) => Deed::Command(Command::Read(read)),
            Asking::Rewrite(rewrite) => Deed::Command(Command::Rewrite(rewrite)),
            Asking::Model(named) => Deed::Command(Command::Model(self.bureau.pick(named)?)),
            Asking::Recall { life } => Deed::Recall { life },
            Asking::Stop { life, job } => Deed::Stop { life, job },
        };
        self.port
            .act(asked, agent, deed)
            .map_err(|why| why.to_string())
    }

    /// Write the window what there is to tell: lines, then refusals, then how far
    /// the log is certified, then presents; [`Down::Over`] last.
    fn tell(&self, seat: u64, troubles: usize, mut out: impl Write) -> io::Result<()> {
        let mut log = match self.port.record() {
            Ok(log) => log,
            Err(why) => {
                let trouble = format!("the run's log cannot be read: {why}");
                say(&mut out, &Down::Trouble(trouble))?;
                out.flush()?;
                return Err(why);
            }
        };
        let mut told = Told::new(troubles);
        // Before any birth: no line says that a root was cut.
        let presents = self.state().presents.news(&mut told.presents);
        for present in presents {
            say(&mut out, &Down::Present(present))?;
        }
        loop {
            let (written, words, last) = self.round(seat, &mut told);
            if written > told.sent {
                let due = written - told.sent;
                if io::copy(&mut (&mut log).take(due), &mut out)? != due {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the run log is shorter than the run says",
                    ));
                }
                told.sent = written;
            }
            for word in &words {
                say(&mut out, word)?;
            }
            out.flush()?;
            if last {
                return Ok(());
            }
        }
    }

    /// Wait until there is something to tell, and take it: how far the log is
    /// written, the words, and whether they are the last.
    fn round(&self, seat: u64, told: &mut Told) -> (u64, Vec<Down>, bool) {
        let mut state = self.state();
        loop {
            let mine = &state.seats[&seat];
            if mine.gone || state.closing {
                let words = mine.refused.iter().cloned().map(Down::Trouble).collect();
                return (told.sent, words, true);
            }
            let ready = if !state.over {
                state.presents.has_news(&told.presents)
                    || state.reach != told.reach
                    || !mine.declined.is_empty()
                    || state.troubles.len() > told.troubles
            } else if let Some(line) = told.final_line {
                state.reach.certified.commit >= line
            } else {
                // Before the last word, so that whatever was asked is settled.
                let line = state.reach.written.commit;
                drop(state);
                told.final_line = Some(self.port.certify(line).map_or(0, |()| line));
                state = self.state();
                continue;
            };
            if ready {
                break;
            }
            state = self.changed.wait_ignore_poison(state);
        }
        let mut words = Vec::new();
        // A refusal first: the certification of a later act settles all before it.
        if let Some(mine) = state.seats.get_mut(&seat) {
            let declined = mem::take(&mut mine.declined).into_iter();
            words.extend(declined.map(|(act, why)| Down::Declined { act, why }));
        }
        // Then certification: a birth is certified before its creator can die,
        // so the window opens the new tab before it closes the old.
        if state.reach.certified != told.reach.certified {
            words.push(Down::Certified(state.reach.certified));
        }
        let presents = state.presents.news(&mut told.presents);
        words.extend(presents.into_iter().map(Down::Present));
        let troubles = state.troubles[told.troubles..].iter().cloned();
        words.extend(troubles.map(Down::Trouble));
        if state.over {
            words.push(Down::Over {});
        }
        (told.reach, told.troubles) = (state.reach, state.troubles.len());
        (state.reach.written.end, words, state.over)
    }
}

/// The window's next word, or `None` once it has no more.
fn read_up(input: &mut impl BufRead) -> io::Result<Option<Up>> {
    let mut line = Vec::new();
    if input.read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    serde_json::from_slice(&line).map(Some).map_err(|why| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the window sent what is not a word: {why}"),
        )
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::agent::testkit;

    #[test]
    fn a_refusal_goes_before_the_certification_that_settles_a_later_act() {
        let host = testkit::host(testkit::trunk(false));
        let bureau = Arc::new(Bureau::scripted([]));
        let project = Err("no project".into());
        let hub = Hub::new(
            host.port(),
            bureau,
            Card(Vec::new()),
            BTreeMap::new(),
            project,
        );
        let seat = Seat {
            declined: vec![(1, "no".into())],
            ..Seat::default()
        };
        let _ = hub.change(|state| state.seats.insert(1, seat));
        let (_, words, _) = hub.round(1, &mut Told::new(0));
        let at = |wanted: fn(&Down) -> bool| words.iter().position(wanted).expect("it is told");
        let refused = at(|word| matches!(word, Down::Declined { .. }));
        assert!(refused < at(|word| matches!(word, Down::Certified(_))));
    }
}
