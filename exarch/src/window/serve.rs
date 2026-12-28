//! The hub tracks each agent's live state and sends changes to windows.
//! It never holds its lock while reading the log or writing to a window, so a
//! window that does not read delays only itself.

use super::live::{self, LiveStates};
use super::messages::{
    Greeting, LiveUpdate, NumberedAction, RunInfo, SHAPE, SentAction, Session, ToRun, ToWindow,
    send, shape_of,
};
use super::socket::{Socket, SocketStream, UnixListener};
#[cfg(test)]
use super::{Dial, Ends};
use super::{broken, next_line};
use crate::account_store::StoreErrors;
use crate::agent_directory::{
    ActionId, AgentDirectory, BusReceiver, Command, LogCursors, Signal, UserAction,
};
use crate::app::now_unix_ms;
use crate::provider::credential::CredentialStore;
use crate::provider::{ProviderSource, state};
use crate::record::{Commit, Cursor, Record, Token};
use ral_core::own::OwnDir;
use ral_core::sync::{CondvarExt as _, LockExt as _};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::panic::resume_unwind;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use std::{mem, thread};

/// How long a run that is over waits for its windows to hang up.
const PARTING: Duration = Duration::from_secs(5);
/// How long a window is told nothing before it is sent [`ToWindow::Beat`].
const BEAT: Duration = Duration::from_secs(5);

/// Reads the accounts anew, and says what could not be read.
pub(crate) type Reread = Arc<dyn Fn(&Mutex<CredentialStore>) -> StoreErrors + Send + Sync>;

pub(crate) struct Hub {
    directory: AgentDirectory,
    reread: Reread,
    provider_source: Arc<ProviderSource>,
    run_info: RunInfo,
    /// The path to save a model change, or the reason it cannot be saved.
    project: Result<OwnDir, String>,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    reach: LogCursors,
    live_states: LiveStates,
    troubles: Vec<String>,
    /// For each window, refusals that have not yet been sent.
    declined: BTreeMap<u64, Vec<(u64, String)>>,
    /// How many windows have been served.
    served: u64,
    /// All has ended.
    ended: bool,
}

/// How far one window has been told.
struct WindowProgress {
    reach: LogCursors,
    sent_states: live::SentStates,
    troubles: usize,
}

/// The hub, as held by threads that nobody joins. `_back` is dropped after `hub`,
/// so [`Hub::open_to`] learns when the last of them has let go.
pub(crate) struct HubHandle {
    pub(crate) hub: Arc<Hub>,
    _back: Sender<Infallible>,
}

/// Serve whoever comes, until the hub is gone or the process ends.
fn listen(handle: &Weak<HubHandle>, listener: &UnixListener) {
    loop {
        let accepted = listener.accept();
        let Some(handle) = handle.upgrade() else {
            return;
        };
        let served = accepted.and_then(|(stream, _)| {
            let half = SocketStream::new(stream, None);
            thread::Builder::new().spawn(move || drop(handle.hub.serve(half.clone(), half, false)))
        });
        if served.is_err() {
            // Too many files or threads: there may be room again.
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Runs at the end of its scope, also at a panic.
pub(crate) struct Finally<F: FnMut()>(pub(crate) F);

impl<F: FnMut()> Drop for Finally<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

impl Hub {
    pub(crate) fn new(
        directory: AgentDirectory,
        provider_source: Arc<ProviderSource>,
        run_info: RunInfo,
        project: Result<OwnDir, String>,
        reread: Reread,
    ) -> Arc<Self> {
        let state = State {
            reach: directory.reach(),
            live_states: LiveStates::default(),
            troubles: Vec::new(),
            declined: BTreeMap::new(),
            served: 0,
            ended: false,
        };
        Arc::new(Self {
            directory,
            reread,
            provider_source,
            run_info,
            project,
            state: Mutex::new(state),
            changed: Condvar::new(),
        })
    }

    /// Follow `feed`, and serve every stream dialled, while `body` runs, which
    /// must drop its windows before it returns.
    #[cfg(test)]
    pub(crate) fn host<T>(
        self: &Arc<Self>,
        feed: &BusReceiver,
        body: impl FnOnce(&Dial<'_>) -> T,
    ) -> T {
        thread::scope(|scope| {
            let _follower = scope.spawn(|| {
                let uncertified = self.follow(feed);
                let _ = self.ended(uncertified, Vec::new());
            });
            let _unfollow = Finally(|| feed.close());
            body(&|| -> io::Result<Ends> {
                let (from_window, to_run) = io::pipe()?;
                let (from_run, to_window) = io::pipe()?;
                // A window learns of a failure here by the end of its stream.
                let _window = thread::Builder::new().spawn_scoped(scope, move || {
                    drop(self.serve(from_window, to_window, true));
                })?;
                Ok((Box::new(from_run), Box::new(to_run)))
            })
        })
    }

    /// Serve `socket`, if any, while `body` runs, which should return only after
    /// [`Self::ended`]; then wait a while for the detached threads to deliver that.
    ///
    /// # Errors
    /// The exarchate cannot listen, or `body`'s.
    pub(crate) fn open_to(
        self: &Arc<Self>,
        socket: Option<&Socket>,
        body: impl FnOnce(&Arc<HubHandle>) -> Result<(), String>,
    ) -> Result<(), String> {
        let (back, all_back) = mpsc::channel();
        let hub = Arc::clone(self);
        let handle = Arc::new(HubHandle { hub, _back: back });
        let listening = socket.map_or(Ok(()), |socket| {
            let listener = socket.listener()?;
            let handle = Arc::downgrade(&handle);
            (thread::Builder::new().spawn(move || listen(&handle, &listener))).map(drop)
        });
        if listening.is_err() {
            self.end_run();
        }
        let done = body(&handle);
        drop(handle);
        // The hub holds the run's folder, and Windows removes no folder that is held.
        let _ = all_back.recv_timeout(PARTING);
        listening
            .map_err(|why| format!("the exarchate cannot listen for windows: {why}"))
            .and(done)
    }

    pub(crate) fn end_run(&self) {
        self.directory.end_run();
    }

    /// As [`AgentDirectory::end_unless_said_since`].
    pub(crate) fn end_unless_said_since(&self, line: u64) {
        self.directory.end_unless_said_since(line);
    }

    /// Whether any window was greeted.
    pub(crate) fn has_greeted(&self) -> bool {
        self.state().served > 0
    }

    /// Tell every window of `why`; what is told before any has come, the first hears.
    pub(crate) fn trouble(&self, why: String) {
        self.change(|state| state.troubles.push(why));
    }

    /// Say the last word, once all has ended, and before it what went wrong in that, which it
    /// returns: the `failures`, and what [`Self::follow`] says if none of them does.
    pub(crate) fn ended(
        &self,
        uncertified: Option<String>,
        mut failures: Vec<String>,
    ) -> Vec<String> {
        failures.extend(uncertified.filter(|why| !failures.contains(why)));
        self.change(|state| {
            state.troubles.extend_from_slice(&failures);
            state.ended = true;
        });
        failures
    }

    /// The bytes of unfinished text that the hub holds.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.state().live_states.kept()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock_ignore_poison()
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let changed = change(&mut self.state());
        self.changed.notify_all();
        changed
    }

    /// Take in `feed` until every root is dead, and certify the log's last line, or say why it is
    /// not: no root may be left whose fault would.
    pub(crate) fn follow(&self, feed: &BusReceiver) -> Option<String> {
        loop {
            let next = match feed.try_recv() {
                Ok(signal) => Ok(signal),
                // Nothing is queued, so every birth has been heard.
                Err(_) if self.state().live_states.ended() => break,
                Err(_) => feed.recv(),
            };
            let Ok(signal) = next else { return None };
            self.hear(signal);
        }
        // Before the last word, so that whatever was asked is settled.
        let last = self.directory.reach().written.commit;
        let certified = self.directory.certify(last);
        let reach = self.directory.reach();
        self.change(|state| state.reach = reach);
        certified.err().map(|why| why.to_string())
    }

    fn hear(&self, signal: Signal) {
        match signal {
            Signal::Commit(commits) => {
                // A switched model is saved before its line can be seen.
                commits.iter().for_each(|commit| self.save_switch(commit));
                // One change, so that no window sees a line and its unfinished copy apart.
                self.change(|state| {
                    for commit in &commits {
                        state.live_states.record(commit);
                        let line = Cursor {
                            commit: commit.number(),
                            end: commit.bytes().end,
                        };
                        state.reach.written = state.reach.written.max(line);
                    }
                });
            }
            Signal::Born(id, parent) => {
                self.change(|state| state.live_states.born(id, parent.is_none(), now_unix_ms()));
            }
            Signal::Transient(id, transient) => {
                self.change(|state| state.live_states.hear(id, transient, now_unix_ms()));
            }
            // One queued before the hub was made may be older.
            Signal::Log(reach) => self.change(|state| state.reach = state.reach.max(reach)),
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
                .directory
                .certify(commit.number())
                .map_err(|why| why.to_string())
                .and_then(|()| {
                    let project = self.project.as_ref().map_err(Clone::clone)?;
                    state::save(project, &switched)
                });
            if let Err(why) = saved {
                let trouble = format!(
                    "the choice of {} is not saved, so the next launch opens on the one before: {why}",
                    switched.model
                );
                self.trouble(trouble);
            }
        }
    }

    /// Serve one window over `input` and `output`, until the run is over or
    /// the window has gone. One that comes to a run that is ending finds it
    /// gone, unless it is the `starter`'s.
    ///
    /// # Errors
    /// The window sent what is not a word or not the word for now, or the log or
    /// `output` failed.
    pub(crate) fn serve(
        self: &Arc<Self>,
        input: impl Read + Send,
        output: impl Write + Send,
        starter: bool,
    ) -> io::Result<()> {
        let mut input = BufReader::new(input);
        let mut output = BufWriter::new(output);
        let hello = next_line(&mut input)?.unwrap_or_default();
        let window = match serde_json::from_slice(&hello) {
            Ok(ToRun::Hello {
                shape: SHAPE,
                window,
            }) => Some(window),
            // The greeting bears this run's number, and the window says both.
            _ if shape_of(&hello).is_some_and(|shape| shape != SHAPE) => None,
            _ => return Err(broken("a window must say hello before anything else")),
        };
        // Counted before it is greeted.
        let visit = window.as_ref().map(|_| self.directory.visit(starter));
        let Ok(_visit) = visit.transpose() else {
            return Ok(());
        };
        let troubles = match &*self.state() {
            State { served: 0, .. } => 0,
            state => state.troubles.len(),
        };
        send(&mut output, &ToWindow::Greeting(self.greeting()))?;
        output.flush()?;
        let Some(window) = window else {
            return Ok(());
        };
        let mut state = self.state();
        state.served += 1;
        let number = state.served;
        let _ = state.declined.insert(number, Vec::new());
        let told = WindowProgress {
            reach: LogCursors {
                written: Cursor::start(),
                certified: Cursor::start(),
            },
            sent_states: live::SentStates::default(),
            troubles,
        };
        // Before this window can act, and so end an agent.
        let gone = state.live_states.gone();
        drop(state);
        let left = Finally(|| drop(self.change(|state| state.declined.remove(&number))));
        // Certification has a thread of its own, so that a Stop waits for no sync.
        let (lines, certify) = mpsc::channel();
        thread::scope(|scope| {
            let reader = scope.spawn(move || {
                let _left = left;
                self.obey(number, &window, input, &lines)
            });
            let _certifier = scope.spawn(move || {
                for line in certify {
                    // A failed sync fails the run, and each root's fault says why.
                    drop(self.directory.certify(line));
                }
            });
            self.tell(number, gone, told, output)?;
            reader.join().unwrap_or_else(|panic| resume_unwind(panic))
        })
    }

    fn greeting(&self) -> Greeting {
        let (written, foremost) = {
            let state = self.state();
            (state.reach.written, state.live_states.foremost())
        };
        let session = foremost.and_then(|(agent, state, since)| {
            let model = self.directory.selected(agent)?.model;
            Some(Session {
                model,
                state,
                since,
            })
        });
        Greeting {
            shape: SHAPE,
            now: now_unix_ms(),
            run_info: self.run_info.clone(),
            session,
            written,
        }
    }

    /// Do what window `number` asks until it has no more to say.
    fn obey(
        self: &Arc<Self>,
        number: u64,
        window: &Token,
        mut input: impl BufRead,
        certify: &Sender<u64>,
    ) -> io::Result<()> {
        while let Some(word) = read_to_run(&mut input)? {
            let line = match word {
                ToRun::Hello { .. } => return Err(broken("the window said hello twice")),
                ToRun::NumberedAction(action) => {
                    let asked = action.number;
                    match self.act(window.clone(), action) {
                        Ok(line) => line,
                        Err(why) => {
                            self.change(|state| {
                                let declined = state.declined.get_mut(&number);
                                declined.expect("listened to").push((asked, why));
                            });
                            None
                        }
                    }
                }
                ToRun::Sync(line) => Some(line),
                ToRun::Accounts { gone } => {
                    self.reread_accounts(gone.as_deref());
                    None
                }
                ToRun::Quit {} => {
                    self.directory.end_run();
                    None
                }
            };
            // The certifier outlives every sender.
            line.map(|line| certify.send(line));
        }
        Ok(())
    }

    /// `gone` is dropped before the next word is obeyed; the stores, which may hang, are read
    /// on a thread that nobody joins, and which holds neither the hub nor so the run's folder.
    fn reread_accounts(self: &Arc<Self>, gone: Option<&str>) {
        let Some(stores) = self.provider_source.stores() else {
            return;
        };
        let store = Arc::clone(&stores.store);
        if let Some(gone) = gone {
            store.lock_ignore_poison().suspend(gone);
        }
        let (reread, hub) = (Arc::clone(&self.reread), Arc::downgrade(self));
        let reading = thread::Builder::new().spawn(move || {
            let unread = reread(&store);
            if let Some(hub) = hub.upgrade() {
                hub.change(|state| state.troubles.extend(unread));
            }
        });
        if let Err(why) = reading {
            let trouble = format!("the accounts could not be read anew: {why}");
            self.trouble(trouble);
        }
    }

    fn act(&self, window: Token, action: NumberedAction) -> Result<Option<u64>, String> {
        let NumberedAction {
            number,
            agent,
            action,
        } = action;
        let action = match action {
            SentAction::Post(text) => UserAction::Post(text),
            SentAction::ContextRead(read) => UserAction::Command(Command::ContextRead(read)),
            SentAction::ContextRewrite(rewrite) => {
                UserAction::Command(Command::ContextRewrite(rewrite))
            }
            SentAction::Model(named) => {
                UserAction::Command(Command::Model(self.provider_source.pick(named)?))
            }
            SentAction::Folder(change) => UserAction::Command(Command::Folder(change)),
            SentAction::Recall => UserAction::Recall,
            SentAction::Stop(job) => UserAction::Stop(job),
        };
        self.directory
            .act(
                ActionId {
                    window,
                    action: number,
                },
                agent,
                action,
            )
            .map_err(|why| why.to_string())
    }

    /// Write window `number` who had `gone` as it came, and then what there is to tell, until it has gone or has
    /// heard [`ToWindow::Ended`].
    fn tell(
        &self,
        number: u64,
        gone: Vec<LiveUpdate>,
        mut told: WindowProgress,
        mut out: impl Write,
    ) -> io::Result<()> {
        let mut log = match self.directory.record() {
            Ok(log) => log,
            Err(why) => {
                let trouble = format!("the run's log cannot be read: {why}");
                return send(&mut out, &ToWindow::Trouble(trouble)).and_then(|()| out.flush());
            }
        };
        // Before any birth: no line says that a root was cut.
        for update in gone {
            send(&mut out, &ToWindow::LiveUpdate(update))?;
        }
        while let Some((due, words)) = self.round(number, &mut told, BEAT) {
            if io::copy(&mut (&mut log).take(due), &mut out)? != due {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the run log is shorter than the run says",
                ));
            }
            for word in &words {
                send(&mut out, word)?;
            }
            out.flush()?;
            if matches!(words.last(), Some(ToWindow::Ended {})) {
                break;
            }
        }
        Ok(())
    }

    /// Wait until there is something to tell, and take it: how many more bytes of
    /// the log, and the words after them, or a beat after `quiet`. `None` once the window has gone.
    fn round(
        &self,
        number: u64,
        told: &mut WindowProgress,
        quiet: Duration,
    ) -> Option<(u64, Vec<ToWindow>)> {
        let mut state = self.state();
        let beat = Instant::now() + quiet;
        loop {
            // A refusal comes first: certifying a later action settles all earlier ones.
            let declined = mem::take(state.declined.get_mut(&number)?).into_iter();
            let mut words: Vec<_> = declined
                .map(|(action, why)| ToWindow::Declined { action, why })
                .collect();
            // Then certification: a birth is certified before its creator can die,
            // so the window opens the new tab before it closes the old.
            if state.reach.certified != told.reach.certified {
                words.push(ToWindow::Certified(state.reach.certified.commit));
            }
            let live_states = state.live_states.changed(&mut told.sent_states);
            words.extend(live_states.into_iter().map(ToWindow::LiveUpdate));
            let troubles = state.troubles[told.troubles..].iter().cloned();
            words.extend(troubles.map(ToWindow::Trouble));
            if state.ended {
                words.push(ToWindow::Ended {});
            }
            let due = state.reach.written.end - told.reach.written.end;
            (told.reach, told.troubles) = (state.reach, state.troubles.len());
            if due > 0 || !words.is_empty() {
                return Some((due, words));
            }
            let Some(left) = beat.checked_duration_since(Instant::now()) else {
                return Some((0, vec![ToWindow::Beat {}]));
            };
            state = self.changed.wait_timeout_ignore_poison(state, left).0;
        }
    }
}

/// The window's next word, or `None` once it has no more.
fn read_to_run(input: &mut impl BufRead) -> io::Result<Option<ToRun>> {
    let line = next_line(input)?;
    line.map(|line| serde_json::from_slice(&line))
        .transpose()
        .map_err(|why| broken(format!("the window sent what is not a word: {why}")))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::agent::testkit;
    use crate::app::EXARCH;
    use crate::provider::ProviderStores;
    use crate::provider::accounts::find;
    use crate::record::{AgentId, NonEmpty, Record, Transient};
    use crate::window::window_log::tests::WAIT;

    fn unread() -> Reread {
        Arc::new(|_| StoreErrors::new())
    }

    /// How far a window that has read nothing is told.
    fn untold() -> WindowProgress {
        WindowProgress {
            reach: LogCursors {
                written: Cursor::start(),
                certified: Cursor::start(),
            },
            sent_states: live::SentStates::default(),
            troubles: 0,
        }
    }

    #[test]
    fn a_window_comes_by_the_socket_and_hears_the_end_of_the_run() {
        ral_core::isolated!(
            a_window_comes_by_the_socket_and_hears_the_end_of_the_run,
            || {
                use crate::window::{WindowEvent, attach};
                const RUN: &str = "2026-12-24-101502-4711";
                let state = tempfile::tempdir().unwrap();
                // SAFETY: the test has a process of its own.
                unsafe { std::env::set_var("XDG_STATE_HOME", state.path()) };
                let host = testkit::host(testkit::trunk(false));
                let provider_source = Arc::new(ProviderSource::scripted([]));
                let run_info = RunInfo::for_test(BTreeMap::new());
                let none = Err("none".into());
                let hub = Hub::new(host.directory(), provider_source, run_info, none, unread());
                hub.trouble("said before any window came".into());
                let socket = Socket::bind(EXARCH, RUN).unwrap();
                let mut hearing = None;
                let come = |_: &Arc<HubHandle>| {
                    let mut window = thread::scope(|scope| {
                        let _following = scope.spawn(|| hub.follow(host.feed()));
                        let _end = Finally(|| hub.end_run());
                        let mut window = attach::living(EXARCH, RUN)?.expect("it lives");
                        assert!(matches!(window.within(WAIT), Some(WindowEvent::Born(_))));
                        Ok::<_, String>(window)
                    })?;
                    // Every agent is dead, and the exarchate is not over yet.
                    let mut early = Vec::new();
                    while let Some(event) = window.within(Duration::from_millis(100)) {
                        assert!(!matches!(event, WindowEvent::Ended | WindowEvent::Lost(_)));
                        if let WindowEvent::Trouble(why) = event {
                            early.push(why);
                        }
                    }
                    assert_eq!(early, ["said before any window came"]);
                    let another = attach::living(EXARCH, RUN)?;
                    assert!(another.is_none(), "it is ending, and is to be waited for");
                    let _ = hub.ended(None, vec!["it was not seen to stop".into()]);
                    hearing = Some(thread::spawn(move || {
                        let mut last = std::iter::from_fn(|| window.within(WAIT)).filter(|event| {
                            !matches!(event, WindowEvent::Certified | WindowEvent::LiveState)
                        });
                        [last.next(), last.next()]
                    }));
                    Ok(())
                };
                hub.open_to(Some(&socket), come).unwrap();
                // The listening thread lives on, and must not hold the run's folder.
                assert!(Arc::into_inner(hub).is_some());
                let end = hearing.expect("it came").join().unwrap();
                let [Some(WindowEvent::Trouble(why)), Some(WindowEvent::Ended)] = end else {
                    panic!("the end is said last, after what went wrong in it");
                };
                assert_eq!(why, "it was not seen to stop");
            }
        );
    }

    #[test]
    fn a_withdrawal_is_obeyed_at_once_though_the_stores_hang() {
        const KEY: &str = "sk-planted-in-the-store";
        let store = CredentialStore::of(&[]);
        let account = find(&store, "openrouter").unwrap();
        account.save(KEY.into());
        let stores = ProviderStores::offline_for_test(store);
        let (release, hung) = mpsc::channel::<()>();
        let hung = Mutex::new(hung);
        let reread: Reread = Arc::new(move |_| {
            let _ = hung.lock_ignore_poison().recv_timeout(WAIT);
            StoreErrors::new()
        });
        let host = testkit::host(testkit::trunk(false));
        let provider_source = Arc::new(ProviderSource::Live(stores));
        let run_info = RunInfo::for_test(BTreeMap::new());
        let none = Err("none".into());
        let hub = Hub::new(host.directory(), provider_source, run_info, none, reread);
        let began = Instant::now();
        hub.host(host.feed(), |_| {
            let (from_window, mut to_run) = io::pipe().unwrap();
            let (from_run, to_window) = io::pipe().unwrap();
            let served = Arc::clone(&hub);
            let serving = thread::spawn(move || served.serve(from_window, to_window, true));
            let words = [
                ToRun::Hello {
                    shape: SHAPE,
                    window: Token::mint().unwrap(),
                },
                ToRun::Accounts {
                    gone: Some("openrouter".into()),
                },
                ToRun::Quit {},
            ];
            for word in &words {
                send(&mut to_run, word).unwrap();
            }
            let mut from_run = BufReader::new(from_run);
            let mut told = Vec::new();
            while !told.ends_with(b"{\"ended\":{}}\n") {
                told.extend(next_line(&mut from_run).unwrap().expect("a word"));
            }
            assert!(account.credential().is_none());
            assert!(!String::from_utf8(told).unwrap().contains(KEY));
            // Nor does the store hold up the end of the serving.
            drop(to_run);
            serving.join().unwrap().unwrap();
            assert!(began.elapsed() < WAIT, "the stores held up the words");
        });
        // The reading still hangs, and must not hold the run's folder.
        assert!(Arc::into_inner(hub).is_some());
        drop(release);
    }

    #[test]
    fn a_delta_and_its_line_in_one_round_leave_nothing_but_a_beat_to_tell() {
        let host = testkit::host(testkit::trunk(false));
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let run_info = RunInfo::for_test(BTreeMap::new());
        let none = Err("none".into());
        let hub = Hub::new(host.directory(), provider_source, run_info, none, unread());
        let _ = hub.change(|state| state.declined.insert(1, Vec::new()));
        let id = AgentId::new(0);
        hub.hear(Signal::Born(id, None));
        hub.hear(Signal::Transient(id, Transient::Token("Hi".into())));
        let rows = NonEmpty::one(Record::from(testkit::answer_row("Hi")));
        let commit = Commit::placeholder(id, 9, rows);
        hub.hear(Signal::Commit(NonEmpty::one(commit)));
        let mut told = untold();
        let (_, words) = (hub.round(1, &mut told, BEAT)).expect("the window is there");
        let update = words.iter().find_map(|word| match word {
            ToWindow::LiveUpdate(update) => Some(update),
            _ => None,
        });
        assert_eq!(update.expect("it is told").answer.add, "");
        assert_eq!(hub.state().reach.written.commit, 9);
        let next = hub.round(1, &mut told, Duration::ZERO);
        assert!(matches!(next, Some((0, words)) if matches!(words[..], [ToWindow::Beat {}])));
    }

    /// The machine's end may take long, and what was asked is settled before it.
    #[test]
    fn the_last_certification_is_told_before_the_end() {
        let agent = testkit::trunk(false);
        let feed = testkit::observe(&agent);
        let run = &agent.fleet.log;
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let run_info = RunInfo::for_test(BTreeMap::new());
        let none = Err("none".into());
        let directory = AgentDirectory::new(Arc::clone(run));
        let hub = Hub::new(directory, provider_source, run_info, none, unread());
        let _ = hub.change(|state| state.declined.insert(1, Vec::new()));
        let last = testkit::end_uncertified(&agent);
        run.before_sync(|| {
            thread::sleep(Duration::from_millis(300));
            Ok(())
        });
        let (told, telling) = mpsc::channel();
        let hearing = Arc::clone(&hub);
        thread::spawn(move || {
            let mut heard = untold();
            while let Some((_, words)) = hearing.round(1, &mut heard, BEAT) {
                let settled = |word: &_| matches!(word, ToWindow::Certified(line) if *line == last);
                if words.iter().any(settled) {
                    return told.send(()).unwrap();
                }
            }
        });
        assert_eq!(hub.follow(feed.rx()), None);
        telling.recv_timeout(WAIT).expect("it is told");
    }

    #[test]
    fn a_refusal_goes_before_the_certification_that_settles_a_later_act() {
        let host = testkit::host(testkit::trunk(false));
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let project = Err("no project".into());
        let hub = Hub::new(
            host.directory(),
            provider_source,
            RunInfo::for_test(BTreeMap::new()),
            project,
            unread(),
        );
        let declined = vec![(1, "no".into())];
        let _ = hub.change(|state| state.declined.insert(1, declined));
        let mut told = untold();
        let (_, words) = (hub.round(1, &mut told, BEAT)).expect("the window is there");
        let at = |wanted: fn(&ToWindow) -> bool| words.iter().position(wanted).expect("it is told");
        let refused = at(|word| matches!(word, ToWindow::Declined { .. }));
        assert!(refused < at(|word| matches!(word, ToWindow::Certified(_))));
    }
}
