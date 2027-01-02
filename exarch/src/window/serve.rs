//! The hub sends each window the log's lines, and what [`crate::exarchate::Live`] holds beside
//! them. It never holds its lock while reading the log or writing to a window, so a
//! window that does not read delays only itself.

use super::accounts::{Answer, Question, answer};
use super::messages::{
    ExarchateInfo, FromWindow, Greeting, NumberedAction, Past, SHAPE, Session, ToWindow, measured,
    send, shape_of,
};
use super::socket::{Socket, SocketStream, UnixListener};
use super::{broken, next_line};
use crate::account_store::StoreErrors;
use crate::agent_directory::{ActionId, AgentDirectory, SentStates, UserAction};
use crate::app::now_unix_ms;
use crate::exarchate::IdleLimit;
use crate::provider::ProviderSource;
use crate::provider::credential::CredentialStore;
use crate::record::{Token, Unavailable};
use ral_core::sync::LockExt as _;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek as _, SeekFrom, Write};
use std::panic::resume_unwind;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use std::{mem, thread};

/// How long an exarchate that is over waits for its windows to hang up.
const PARTING: Duration = Duration::from_secs(5);
/// How long a window is told nothing before it is sent [`ToWindow::Beat`].
const BEAT: Duration = Duration::from_secs(5);
const BEGUN_AGAIN: &str = "the exarchate had ended while there was no link, and was begun again";

/// Reads the accounts anew, and says what could not be read.
pub(crate) type Reread = Arc<dyn Fn(&Mutex<CredentialStore>) -> StoreErrors + Send + Sync>;

pub(crate) struct Hub {
    directory: AgentDirectory,
    reread: Reread,
    provider_source: Arc<ProviderSource>,
    info: ExarchateInfo,
    /// Taken under [`crate::exarchate::Live`]'s lock, and never held while that one is taken.
    state: Mutex<State>,
}

/// What the hub alone knows. Each change wakes `Live`'s waiters.
struct State {
    /// For each window, what is said to it alone and has not yet been sent.
    replies: BTreeMap<u64, Vec<ToWindow>>,
    /// How many windows have been served.
    served: u64,
    /// All has ended.
    ended: bool,
}

/// How far one window has been told.
#[derive(Default)]
struct WindowProgress {
    /// Bytes of the log that it has.
    has: u64,
    certified: u64,
    sent_states: SentStates,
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
        #[cfg(windows)]
        if let Ok((stream, _)) = &accepted
            && !matches!(super::socket::from_a_sandbox(stream), Ok(false))
        {
            continue;
        }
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
        info: ExarchateInfo,
        reread: Reread,
    ) -> Arc<Self> {
        let state = State {
            replies: BTreeMap::new(),
            served: 0,
            ended: false,
        };
        Arc::new(Self {
            directory,
            reread,
            provider_source,
            info,
            state: Mutex::new(state),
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
            let listener = socket.listener();
            let handle = Arc::downgrade(&handle);
            (thread::Builder::new().spawn(move || listen(&handle, &listener))).map(drop)
        });
        if listening.is_err() {
            self.end();
        }
        let done = body(&handle);
        drop(handle);
        // The hub holds the exarchate's folder, and Windows removes no folder that is held.
        let _ = all_back.recv_timeout(PARTING);
        listening
            .map_err(|why| format!("the exarchate cannot listen for windows: {why}"))
            .and(done)
    }

    pub(crate) fn end(&self) {
        self.directory.end();
    }

    /// As [`AgentDirectory::end_unless_said_since`].
    pub(crate) fn end_unless_said_since(&self, line: u64) {
        self.directory.end_unless_said_since(line);
    }

    /// Whether any window was greeted.
    pub(crate) fn has_greeted(&self) -> bool {
        self.state().served > 0
    }

    /// Say the last word, once all has ended, and before it what went wrong in that, which it
    /// returns: the `failures`, and what [`Self::await_roots`] says if none of them does.
    pub(crate) fn ended(
        &self,
        uncertified: Option<String>,
        mut failures: Vec<String>,
    ) -> Vec<String> {
        failures.extend(uncertified.filter(|why| !failures.contains(why)));
        for why in &failures {
            self.directory.live().trouble(why.clone());
        }
        self.change(|state| state.ended = true);
        failures
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock_ignore_poison()
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let changed = change(&mut self.state());
        self.directory.live().wake();
        changed
    }

    /// Wait until every root is dead, and certify the log's last line, or say why it is
    /// not: no root may be left whose fault would.
    /// An exarchate that has had no window and nothing to do for `idle` is ended.
    pub(crate) fn await_roots(&self, idle: IdleLimit) -> Option<String> {
        // How long an idle one is allowed, and when next to ask whether it has been.
        let mut ask = match idle {
            IdleLimit::After(idle) => Some((idle, idle)),
            IdleLimit::Never => None,
        };
        while (self.directory.live())
            .wait(
                ask.and_then(|(_, after)| Instant::now().checked_add(after)),
                |live| live.agents.ended().then_some(()),
            )
            .is_none()
        {
            ask = ask.and_then(|(idle, _)| Some((idle, self.directory.dissolve_if_idle(idle)?)));
        }
        self.certify_last()
    }

    /// Before the last word, so that whatever was asked is settled.
    fn certify_last(&self) -> Option<String> {
        let last = self.directory.cursors().written.commit;
        let certified = self.directory.certify(last);
        certified.err().map(|why| why.to_string())
    }

    /// Serve one window over `input` and `output`, until the exarchate is over or
    /// the window has gone. One that comes to an exarchate that is ending finds it
    /// gone, unless it is the `starter`'s. One that comes back is told what it has missed.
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
        let (window, past) = match serde_json::from_slice(&hello) {
            Ok(FromWindow::Hello {
                shape: SHAPE,
                window,
                past,
            }) => (window, past),
            // The greeting bears this exarchate's number, and the window says both.
            _ if shape_of(&hello).is_some_and(|shape| shape != SHAPE) => {
                let Ok(greeting) = self.greeting(0) else {
                    return Ok(());
                };
                send(&mut output, &ToWindow::Greeting(greeting))?;
                return output.flush();
            }
            _ => return Err(broken("a window must say hello before anything else")),
        };
        // Before the greeting, whose position then has all that was ever taken of what it had sent.
        let sent = match &past {
            Some(Past::Rejoin(rejoin)) => Some(rejoin.sent),
            _ => None,
        };
        let Ok(visit) = self.directory.visit(starter, &window, sent) else {
            return Ok(());
        };
        let Some(_visit) = visit else {
            return refuse(output, BEGUN_AGAIN.into());
        };
        let log = match self.directory.record() {
            Ok(log) => log,
            Err(why) => {
                return refuse(output, format!("the exarchate's log cannot be read: {why}"));
            }
        };
        let mut told = WindowProgress::default();
        if let Some(Past::Rejoin(rejoin)) = &past {
            (told.has, told.troubles) = (rejoin.read_to, rejoin.troubles);
        } else if self.has_greeted() {
            told.troubles = (self.directory.live()).look(|live| live.troubles.len());
        }
        let Ok(mut greeting) = self.greeting(told.troubles) else {
            return Ok(());
        };
        if told.has > greeting.written.end {
            return Err(broken("the window has read more than there is"));
        }
        if let Some(Past::Prefix { bytes, sum }) = past
            && (1..=greeting.written.end).contains(&bytes)
            && begins(&log, bytes, sum)?
        {
            (greeting.agreed, told.has) = (true, bytes);
        }
        // The hashing may have taken long.
        greeting.now = now_unix_ms();
        send(&mut output, &ToWindow::Greeting(greeting))?;
        output.flush()?;
        let mut state = self.state();
        state.served += 1;
        let number = state.served;
        let _ = state.replies.insert(number, Vec::new());
        drop(state);
        let left = Finally(|| drop(self.change(|state| state.replies.remove(&number))));
        // Certification has a thread of its own, so that a Stop waits for no sync.
        let (lines, certify) = mpsc::channel();
        thread::scope(|scope| {
            // The certifier first: a reader left alone would hold the scope open.
            thread::Builder::new().spawn_scoped(scope, move || {
                for line in certify {
                    // A failed sync fails the exarchate, and each root's fault says why.
                    drop(self.directory.certify(line));
                }
            })?;
            let reader = thread::Builder::new().spawn_scoped(scope, move || {
                let _left = left;
                self.obey(number, &window, input, &lines)
            })?;
            self.tell(number, told, log, output)?;
            reader.join().unwrap_or_else(|panic| resume_unwind(panic))
        })
    }

    fn greeting(&self, troubles: usize) -> Result<Greeting, Unavailable> {
        let (cursors, open) = self.directory.standing()?;
        let foremost = (self.directory.live()).look(|live| live.agents.foremost());
        let session = foremost.and_then(|(agent, state, since)| {
            let model = self.directory.selected(agent)?.model;
            Some(Session {
                model,
                state,
                since,
            })
        });
        Ok(Greeting {
            shape: SHAPE,
            now: now_unix_ms(),
            run_info: self.info.clone(),
            session,
            written: cursors.written,
            certified: cursors.certified.commit,
            open,
            troubles,
            agreed: false,
        })
    }

    /// Do what window `number` asks until it has no more to say.
    fn obey(
        self: &Arc<Self>,
        number: u64,
        window: &Token,
        mut input: impl BufRead,
        certify: &Sender<u64>,
    ) -> io::Result<()> {
        while let Some(word) = read_word(&mut input)? {
            let line = match word {
                FromWindow::Hello { .. } => return Err(broken("the window said hello twice")),
                FromWindow::NumberedAction(action) => {
                    let asked = action.number;
                    let agrees = matches!(action.action, UserAction::Answer { yes: true, .. });
                    let line = self.act(window.clone(), action).unwrap_or_else(|why| {
                        self.reply(number, ToWindow::Declined { action: asked, why });
                        None
                    });
                    if agrees {
                        // A provider may have come or gone.
                        self.answer_aside(None);
                    }
                    line
                }
                FromWindow::Sync(line) => Some(line),
                FromWindow::Accounts { gone } => {
                    if let (Some(gone), Some(stores)) = (gone, self.provider_source.stores()) {
                        stores.store.lock_ignore_poison().suspend(&gone);
                    }
                    self.answer_aside(None);
                    None
                }
                FromWindow::Ask {
                    number: asked,
                    question,
                } => {
                    self.answer_aside(Some((number, asked, question)));
                    None
                }
                FromWindow::Quit {} => {
                    self.directory.end();
                    None
                }
            };
            // The certifier outlives every sender.
            line.map(|line| certify.send(line));
        }
        Ok(())
    }

    /// Say `word` to window `number` alone, if that is still there.
    fn reply(&self, number: u64, word: ToWindow) {
        self.change(|state| {
            if let Some(replies) = state.replies.get_mut(&number) {
                replies.push(word);
            }
        });
    }

    /// Read the stores anew, or answer what a window `asked` under a number. The stores, the
    /// services and the board may hang, so that is done on a thread that nobody joins, and which
    /// holds the hub, and so the exarchate's folder, only to say something or to read the board.
    fn answer_aside(self: &Arc<Self>, asked: Option<(u64, u64, Question)>) {
        let stores = self.provider_source.stores().cloned();
        let (reread, hub) = (Arc::clone(&self.reread), Arc::downgrade(self));
        let reading = thread::Builder::new().spawn(move || {
            if let Some((window, number, Question::Board { of, page })) = &asked {
                if let Some(hub) = hub.upgrade() {
                    let posts = hub.directory.board().read(of, page);
                    let answer = Answer::Board(posts.map_err(|why| why.to_string()));
                    let number = *number;
                    hub.reply(*window, ToWindow::Answer { number, answer });
                }
                return;
            }
            let Some(stores) = stores else {
                return;
            };
            let reread = |store: &_| {
                let unread = reread(store);
                if let Some(hub) = hub.upgrade() {
                    for why in unread {
                        hub.directory.live().trouble(why);
                    }
                }
            };
            let Some((window, number, question)) = asked else {
                return reread(&stores.store);
            };
            answer(&stores, question, reread, |answer| {
                if let Some(hub) = hub.upgrade() {
                    hub.reply(window, ToWindow::Answer { number, answer });
                }
            });
        });
        if let Err(why) = reading {
            let trouble = format!("what a window asked could not be done: {why}");
            self.directory.live().trouble(trouble);
        }
    }

    fn act(&self, window: Token, action: NumberedAction) -> Result<Option<u64>, String> {
        let NumberedAction {
            number,
            agent,
            action,
        } = action;
        let id = ActionId {
            window,
            action: number,
        };
        match action {
            UserAction::Answer { line, yes } => self.directory.answer(id, agent, line, yes),
            action => (self.directory.act(id, agent, action)).map_err(|why| why.to_string()),
        }
    }

    /// Write window `number` what there is to tell, until it has gone or has
    /// heard [`ToWindow::Ended`].
    fn tell(
        &self,
        number: u64,
        mut told: WindowProgress,
        mut log: File,
        mut out: impl Write,
    ) -> io::Result<()> {
        let _ = log.seek(SeekFrom::Start(told.has))?;
        while let Some((due, words)) = self.round(number, &mut told, BEAT) {
            if io::copy(&mut (&mut log).take(due), &mut out)? != due {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the exarchate's log is shorter than it says",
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
        let beat = Instant::now() + quiet;
        let found = self.directory.live().wait(Some(beat), |live| {
            let (mut words, ended) = {
                let mut state = self.state();
                let Some(replies) = state.replies.get_mut(&number) else {
                    return Some(None);
                };
                (mem::take(replies), state.ended)
            };
            // Certification before the states: an agent has one only once its birth is certified,
            // so its tab is open by then, and before its creator's is closed.
            if live.cursors.certified.commit != told.certified {
                words.push(ToWindow::Certified(live.cursors.certified.commit));
            }
            let updates = live.agents.changed(&mut told.sent_states);
            words.extend(updates.into_iter().map(ToWindow::LiveUpdate));
            let troubles = live.troubles.iter().skip(told.troubles).cloned();
            words.extend(troubles.map(ToWindow::Trouble));
            if ended {
                words.push(ToWindow::Ended {});
            }
            let due = live.cursors.written.end - told.has;
            (told.has, told.certified) = (live.cursors.written.end, live.cursors.certified.commit);
            told.troubles = live.troubles.len();
            (due > 0 || !words.is_empty()).then_some(Some((due, words)))
        });
        found.unwrap_or_else(|| Some((0, vec![ToWindow::Beat {}])))
    }
}

/// Whether the first `bytes` of `log`, which change no more, are whole lines with this `sum`.
fn begins(mut log: &File, bytes: u64, sum: [u8; 32]) -> io::Result<bool> {
    if measured(log.take(bytes))? != (bytes, sum) {
        return Ok(false);
    }
    let mut end = [0];
    let _ = log.seek(SeekFrom::Current(-1))?;
    log.read_exact(&mut end)?;
    Ok(end == *b"\n")
}

/// Say `why` instead of a greeting.
fn refuse(mut out: impl Write, why: String) -> io::Result<()> {
    send(&mut out, &ToWindow::Refused(why))?;
    out.flush()
}

/// The window's next word, or `None` once it has no more.
fn read_word(input: &mut impl BufRead) -> io::Result<Option<FromWindow>> {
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
    use crate::record::{Transient, Voice};
    use crate::window::window_log::tests::WAIT;
    use crate::window::{Dial, Ends};
    use std::sync::atomic::{AtomicBool, Ordering};

    impl Hub {
        /// Serve every stream dialled while `body` runs, which must drop its windows
        /// before it returns, and end at the last root's death or at `body`'s return.
        pub(crate) fn host<T>(self: &Arc<Self>, body: impl FnOnce(&Dial<'_>) -> T) -> T {
            let left = AtomicBool::new(false);
            thread::scope(|scope| {
                let _ender = scope.spawn(|| {
                    self.directory.live().wait(None, |live| {
                        (live.agents.ended() || left.load(Ordering::SeqCst)).then_some(())
                    });
                    let _ = self.ended(self.certify_last(), Vec::new());
                });
                let _leave = Finally(|| {
                    left.store(true, Ordering::SeqCst);
                    self.directory.live().wake();
                });
                body(&|| -> io::Result<Ends> {
                    let (from_window, to_exarchate) = io::pipe()?;
                    let (from_exarchate, to_window) = io::pipe()?;
                    // A window learns of a failure here by the end of its stream.
                    let _window = thread::Builder::new().spawn_scoped(scope, move || {
                        drop(self.serve(from_window, to_window, true));
                    })?;
                    Ok((Box::new(from_exarchate), Box::new(to_exarchate)))
                })
            })
        }
    }

    fn unread() -> Reread {
        Arc::new(|_| StoreErrors::new())
    }

    #[test]
    fn a_window_comes_by_the_socket_and_hears_the_end_of_the_exarchate() {
        ral_core::isolated!(
            a_window_comes_by_the_socket_and_hears_the_end_of_the_exarchate,
            || {
                use crate::window::{WindowEvent, attach};
                const NAME: &str = "2026-12-24-101502-4711";
                let state = tempfile::tempdir().unwrap();
                // SAFETY: the test has a process of its own.
                unsafe { std::env::set_var("XDG_STATE_HOME", state.path()) };
                let host = testkit::host(testkit::trunk(false));
                let provider_source = Arc::new(ProviderSource::scripted([]));
                let info = ExarchateInfo::for_test(BTreeMap::new());
                let hub = Hub::new(host.directory(), provider_source, info, unread());
                host.directory()
                    .live()
                    .trouble("said before any window came".into());
                let socket = Socket::bind(EXARCH, NAME).unwrap();
                let mut hearing = None;
                let come = |_: &Arc<HubHandle>| {
                    let mut window = thread::scope(|scope| {
                        let _following = scope.spawn(|| hub.await_roots(IdleLimit::Never));
                        let _end = Finally(|| hub.end());
                        let mut window = attach::living(EXARCH, NAME)?.expect("it lives");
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
                    let another = attach::living(EXARCH, NAME)?;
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
                // The listening thread lives on, and must not hold the exarchate's folder.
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
        let info = ExarchateInfo::for_test(BTreeMap::new());
        let hub = Hub::new(host.directory(), provider_source, info, reread);
        let began = Instant::now();
        hub.host(|_| {
            let (from_window, mut to_exarchate) = io::pipe().unwrap();
            let (from_exarchate, to_window) = io::pipe().unwrap();
            let served = Arc::clone(&hub);
            let serving = thread::spawn(move || served.serve(from_window, to_window, true));
            let words = [
                FromWindow::Hello {
                    shape: SHAPE,
                    window: Token::mint().unwrap(),
                    past: None,
                },
                FromWindow::Accounts {
                    gone: Some("openrouter".into()),
                },
                FromWindow::Quit {},
            ];
            for word in &words {
                send(&mut to_exarchate, word).unwrap();
            }
            let mut from_exarchate = BufReader::new(from_exarchate);
            let mut told = Vec::new();
            while !told.ends_with(b"{\"ended\":{}}\n") {
                told.extend(next_line(&mut from_exarchate).unwrap().expect("a word"));
            }
            assert!(account.credential().is_none());
            assert!(!String::from_utf8(told).unwrap().contains(KEY));
            // Nor does the store hold up the end of the serving.
            drop(to_exarchate);
            serving.join().unwrap().unwrap();
            assert!(began.elapsed() < WAIT, "the stores held up the words");
        });
        // The reading still hangs, and must not hold the exarchate's folder.
        assert!(Arc::into_inner(hub).is_some());
        drop(release);
    }

    #[test]
    fn a_delta_and_its_line_in_one_round_leave_nothing_but_a_beat_to_tell() {
        let mut agent = testkit::trunk(false);
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let info = ExarchateInfo::for_test(BTreeMap::new());
        let directory = AgentDirectory::new(Arc::clone(&agent.fleet.exarchate));
        let hub = Hub::new(directory.clone(), provider_source, info, unread());
        let _ = hub.change(|state| state.replies.insert(1, Vec::new()));
        let log = &mut agent.body.log;
        log.append_user("go".into(), Voice::Human).unwrap();
        agent.emitter().transient(Transient::Token("Hi".into()));
        let message = genai::chat::ChatMessage::assistant("Hi");
        let log = &mut agent.body.log;
        log.append_assistant(message, None, None).unwrap();
        let mut told = WindowProgress::default();
        let (_, words) = (hub.round(1, &mut told, BEAT)).expect("the window is there");
        let update = words.iter().find_map(|word| match word {
            ToWindow::LiveUpdate(update) => Some(update),
            _ => None,
        });
        assert_eq!(update.expect("it is told").answer.add, "");
        assert_eq!(told.has, directory.cursors().written.end);
        let next = hub.round(1, &mut told, Duration::ZERO);
        assert!(matches!(next, Some((0, words)) if matches!(words[..], [ToWindow::Beat {}])));
    }

    /// The machine's end may take long, and what was asked is settled before it.
    #[test]
    fn the_last_certification_is_told_before_the_end() {
        let agent = testkit::trunk(false);
        let exarchate = &agent.fleet.exarchate;
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let info = ExarchateInfo::for_test(BTreeMap::new());
        let directory = AgentDirectory::new(Arc::clone(exarchate));
        let hub = Hub::new(directory, provider_source, info, unread());
        let _ = hub.change(|state| state.replies.insert(1, Vec::new()));
        let last = testkit::end_uncertified(&agent);
        exarchate.before_sync(|| {
            thread::sleep(Duration::from_millis(300));
            Ok(())
        });
        let (told, telling) = mpsc::channel();
        let hearing = Arc::clone(&hub);
        thread::spawn(move || {
            let mut heard = WindowProgress::default();
            while let Some((_, words)) = hearing.round(1, &mut heard, BEAT) {
                let settled = |word: &_| matches!(word, ToWindow::Certified(line) if *line == last);
                if words.iter().any(settled) {
                    return told.send(()).unwrap();
                }
            }
        });
        assert_eq!(hub.await_roots(IdleLimit::Never), None);
        telling.recv_timeout(WAIT).expect("it is told");
    }

    #[test]
    fn an_idle_exarchate_is_ended_by_whoever_waits_for_it() {
        let host = testkit::host(testkit::trunk(false));
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let info = ExarchateInfo::for_test(BTreeMap::new());
        let hub = Hub::new(host.directory(), provider_source, info, unread());
        let idle = IdleLimit::After(Duration::from_millis(30));
        assert_eq!(hub.await_roots(idle), None);
        drop(host.end());
    }

    #[test]
    fn certification_goes_before_what_the_agents_do() {
        let host = testkit::host(testkit::trunk(false));
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let hub = Hub::new(
            host.directory(),
            provider_source,
            ExarchateInfo::for_test(BTreeMap::new()),
            unread(),
        );
        let _ = hub.change(|state| state.replies.insert(1, Vec::new()));
        let mut told = WindowProgress::default();
        let (_, words) = (hub.round(1, &mut told, BEAT)).expect("the window is there");
        let at = |wanted: fn(&ToWindow) -> bool| words.iter().position(wanted).expect("it is told");
        let certified = at(|word| matches!(word, ToWindow::Certified(_)));
        let done = at(|word| matches!(word, ToWindow::LiveUpdate(_)));
        assert!(certified < done);
    }
}
