//! Owns the window on the exarchate, the picture and what waits. Hears the user's asks and the
//! window's news; says `ConversationUpdate`s to the page.

use super::{End, FINISHED, InboxMessage, Request};
use crate::desktop_app::{DesktopApp, RuntimeMode};
use crate::page::messages::{
    ConversationUpdate, DesktopEvent, FolderChange, FolderOutcome, FolderRequestId, JobId,
    SharedFolderDto, shared_folders,
};
use crate::page::page_view::PageView;
use exarch::provider::PickByName;
use exarch::record::{AgentId, Commit, Control, Event, Forensic, Record, Verb};
use exarch::window::{ContextRewrite, Opening, Window, WindowEvent};
use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::time::Duration;
use std::{io, mem};

/// The one agent that a person speaks to here.
const ROOT: AgentId = AgentId::new(0);

/// The news taken in before the inbox is looked at again.
const BATCH: usize = 64;

const REWINDING: &str = "The conversation is being rewound, so this message was not sent. \
                         Send it again once the rewind is made or refused.";
const STARTING: &str = "The assistant is still starting up; nothing was rewound.";
const WAITING: &str = "Messages are waiting to be sent, so nothing was rewound. \
                       Take them back with Edit, or let them run, then rewind.";
const WORKING: &str = "The assistant is still working, so nothing was rewound. \
                       Stop it or let it finish, then rewind.";
const UNREADY: &str = "The assistant is still starting up; try switching models once it is ready.";
const UNREAD: &str = "The assistant ended before it had read this message.";
const UNSURE: &str = "The conversation broke off, so whether the assistant has read this message \
                      cannot be confirmed. Review what happened before you send it again.";

const KILLED: &str = "The assistant was just ending, or was stopped while it started, perhaps for \
                      want of memory, or because this program was updated meanwhile. Open the \
                      conversation again; if that does not help, close other programs, or open \
                      this one anew. Then send your message again.";

/// Of an exarchate that is gone, or whose shells are.
fn stopped(live: &OpenWindow) -> String {
    format!(
        "The assistant stopped, so this conversation cannot go on here. Open it again from the \
         list. (details in {})",
        live.window.run()
    )
}

fn uncertified(what: &str) -> String {
    format!("{what} could not be saved safely to disk, so the conversation has ended.")
}

enum DriverPhase {
    Starting(Box<Opening>),
    /// The window is replaying earlier events and retaining the latest folder list.
    Drawing(Box<OpenWindow>, Vec<SharedFolderDto>),
    Live(Box<OpenWindow>),
    Ended,
}

struct OpenWindow {
    window: Window,
    picture: PageView,
}

impl DriverPhase {
    fn window(&mut self) -> Option<&mut OpenWindow> {
        match self {
            Self::Drawing(live, _) | Self::Live(live) => Some(live),
            Self::Starting(_) | Self::Ended => None,
        }
    }
}

pub(super) struct ConversationDriver<P> {
    publish: P,
    desktop: &'static DesktopApp,
    mode: RuntimeMode,
    run: DriverPhase,
    ending: Option<End>,
    held: Vec<Request>,
    /// The changes this window asked, which are answered in that order.
    requests: VecDeque<(FolderRequestId, FolderChange)>,
    /// Said once the log is certified through this line; the text, if it never is.
    due: Option<(u64, Vec<ConversationUpdate>, String)>,
    behind: VecDeque<WindowEvent>,
    /// No more window events or certifications will arrive.
    heard_out: bool,
    /// The queue as last published.
    queue: Vec<String>,
    /// Drawn, and published with the next thing said.
    events: Vec<DesktopEvent>,
    /// More window events may remain after the last batch.
    more: bool,
}

impl<P: FnMut(ConversationUpdate)> ConversationDriver<P> {
    pub(super) fn new(publish: P, desktop: &'static DesktopApp, mode: RuntimeMode) -> Self {
        Self {
            publish,
            desktop,
            mode,
            run: DriverPhase::Ended,
            ending: None,
            held: Vec::new(),
            requests: VecDeque::new(),
            due: None,
            behind: VecDeque::new(),
            heard_out: false,
            queue: Vec::new(),
            events: Vec::new(),
            more: false,
        }
    }

    pub(super) fn begin(&mut self, begun: Result<Opening, String>) {
        match begun {
            Ok(opening) => self.run = DriverPhase::Starting(Box::new(opening)),
            Err(why) => self.fail_to_start(why),
        }
    }

    /// Until the exarchate's last word.
    pub(super) fn run(&mut self, incoming: &Receiver<InboxMessage>) -> End {
        loop {
            if let (DriverPhase::Ended, Some(end)) = (&self.run, self.ending) {
                return end;
            }
            self.take_in(incoming);
            self.greeted();
            self.draw_window_events();
            self.drop_left();
            self.show_queue();
        }
    }

    /// Drain pending input, blocking only when no window events remain.
    fn take_in(&mut self, incoming: &Receiver<InboxMessage>) {
        let patience = if self.more {
            Duration::ZERO
        } else {
            Duration::MAX
        };
        let first = incoming.recv_timeout(patience).ok();
        for incoming in first.into_iter().chain(incoming.try_iter()) {
            match incoming {
                InboxMessage::Request(ask) => self.ask(ask),
                InboxMessage::WindowEvent => {}
            }
        }
    }

    fn say(&mut self, update: ConversationUpdate) {
        self.flush();
        (self.publish)(update);
    }

    fn flush(&mut self) {
        let events = mem::take(&mut self.events);
        if !events.is_empty() {
            (self.publish)(ConversationUpdate::Events { events });
        }
    }

    /// `texts` are the composer's again; `why`, if that was not asked for.
    fn return_unsent(&mut self, texts: Vec<String>, why: Option<&str>) {
        if !texts.is_empty() || why.is_some() {
            let why = why.map(str::to_owned);
            self.say(ConversationUpdate::Back { texts, why });
        }
    }

    fn ask(&mut self, ask: Request) {
        if let Some(end) = self.ending {
            if let Request::Send(text) = ask {
                self.return_unsent(vec![text], end.why_unsent());
            }
            return;
        }
        match ask {
            Request::Send(_) | Request::Change(..) | Request::Accounts(_)
                if !matches!(self.run, DriverPhase::Live(_)) =>
            {
                self.held.push(ask);
            }
            Request::Send(text) => self.message(text),
            Request::Change(request, change) => self.change(request, change),
            Request::Recall => self.recall(),
            Request::Stop(job) => self.stop(job),
            Request::Rewind(turn) => self.rewind(turn),
            Request::Model(named) => self.model(named),
            Request::Accounts(gone) => {
                if let DriverPhase::Live(live) = &mut self.run {
                    live.window.accounts(gone);
                }
            }
            Request::End => self.end(End::ByUser),
            Request::Leave => self.end(End::Left),
        }
    }

    fn message(&mut self, text: String) {
        let DriverPhase::Live(live) = &mut self.run else {
            return;
        };
        if live.window.rewinding(ROOT) {
            self.return_unsent(vec![text], Some(REWINDING));
        } else {
            live.window.post(ROOT, text);
        }
    }

    fn change(&mut self, request: FolderRequestId, change: FolderChange) {
        if let DriverPhase::Live(live) = &mut self.run {
            self.requests.push_back((request, change.clone()));
            live.window.folder(ROOT, change.into());
        }
    }

    fn recall(&mut self) {
        if let DriverPhase::Live(live) = &mut self.run {
            live.window.recall(ROOT);
        }
        self.take_back();
    }

    /// A Stop for a job that is over does nothing.
    fn stop(&mut self, job: JobId) {
        let DriverPhase::Live(live) = &mut self.run else {
            return;
        };
        if live.window.log().job(ROOT) == Some(job.into()) {
            live.window.stop(ROOT);
        }
    }

    fn rewind(&mut self, turn: u64) {
        let refused = match &mut self.run {
            DriverPhase::Live(live) if !live.window.waiting(ROOT).is_empty() => WAITING,
            DriverPhase::Live(live) if !live.window.log().at_rest(ROOT) => WORKING,
            DriverPhase::Live(live) => {
                return live.window.rewrite(ROOT, ContextRewrite::Rewind(turn));
            }
            _ => STARTING,
        };
        self.return_unsent(Vec::new(), Some(refused));
    }

    fn model(&mut self, named: PickByName) {
        match &mut self.run {
            DriverPhase::Live(live) => live.window.model(ROOT, named),
            _ => self.return_unsent(Vec::new(), Some(UNREADY)),
        }
    }

    /// Give the held words back; the changes stay.
    fn take_back(&mut self) {
        let said = |held: &mut Request| matches!(held, Request::Send(_));
        let texts = (self.held.extract_if(.., said))
            .filter_map(Request::into_words)
            .collect();
        self.return_unsent(texts, None);
    }

    /// Open the window, once there is one.
    fn greeted(&mut self) {
        let opening = match mem::replace(&mut self.run, DriverPhase::Ended) {
            DriverPhase::Starting(opening) => opening,
            other => return self.run = other,
        };
        match opening.poll() {
            Err(opening) => self.run = DriverPhase::Starting(opening),
            Ok(Ok(window)) => {
                let picture = PageView::new(ROOT);
                self.run =
                    DriverPhase::Drawing(Box::new(OpenWindow { window, picture }), Vec::new());
            }
            // Its program went without a word.
            Ok(Err(why)) if why.kind() == io::ErrorKind::UnexpectedEof => {
                self.fail_to_start(KILLED.into());
            }
            Ok(Err(why)) => self.fail_to_start(why.to_string()),
        }
    }

    fn fail_to_start(&mut self, why: String) {
        self.fail(why);
        self.leave(true);
    }

    /// Say what there is now, and then what was asked meanwhile.
    fn caught_up(&mut self) {
        let (mut live, folders) = match mem::replace(&mut self.run, DriverPhase::Ended) {
            DriverPhase::Drawing(live, folders)
                if self.ending.is_none() && live.window.caught_up() =>
            {
                (live, folders)
            }
            other => return self.run = other,
        };
        let (log, line) = (live.window.log(), live.window.log().written().commit);
        let opening = log.selected(ROOT).expect("a root has a model").into();
        let run = live.window.run().to_owned();
        let job = log
            .job(ROOT)
            .map(|job| ConversationUpdate::JobBegan { job: job.into() });
        let said = [
            ConversationUpdate::Opening { opening, run },
            ConversationUpdate::Folders { folders },
        ];
        live.window.sync(line);
        self.due = Some((
            line,
            said.into_iter().chain(job).collect(),
            uncertified("The conversation's record"),
        ));
        self.run = DriverPhase::Live(live);
        // An account that is gone is not to have the first words.
        self.held
            .sort_by_key(|ask| !matches!(ask, Request::Accounts(_)));
        // Words in a row are one prompt.
        let mut asks = Vec::new();
        for ask in mem::take(&mut self.held) {
            match (asks.last_mut(), ask) {
                (Some(Request::Send(words)), Request::Send(more)) => {
                    words.push('\n');
                    words.push_str(&more);
                }
                (_, ask) => asks.push(ask),
            }
        }
        for ask in asks {
            self.ask(ask);
        }
    }

    fn tell(&mut self, due: Vec<ConversationUpdate>) {
        for update in due {
            let ends = matches!(&update, ConversationUpdate::FolderChanged { outcome, .. }
                if outcome.ends());
            self.say(update);
            if ends {
                self.end(End::Failed);
            }
        }
    }

    /// The messages not yet taken up, oldest first.
    fn waiting(&self) -> Vec<String> {
        // What waits while the past is drawn may be long taken up.
        let mut messages = match &self.run {
            DriverPhase::Live(live) => live.window.waiting(ROOT),
            _ => Vec::new(),
        };
        messages.extend(self.held.iter().filter_map(|held| match held {
            Request::Send(text) => Some(text.clone()),
            _ => None,
        }));
        messages
    }

    fn show_queue(&mut self) {
        let messages = self.waiting();
        if messages != self.queue {
            self.queue.clone_from(&messages);
            self.say(ConversationUpdate::Queue { messages });
        }
    }

    /// Events after a pending line wait for certification or the end of the stream.
    fn next(&mut self) -> Option<WindowEvent> {
        loop {
            let window = &mut self.run.window()?.window;
            if let Some((_, due, _)) = self.due.take_if(|(line, ..)| window.certified(*line)) {
                self.tell(due);
                continue;
            }
            let free = self.due.is_none() || self.heard_out;
            if free && let Some(event) = self.behind.pop_front() {
                return Some(event);
            }
            match window.within(Duration::ZERO)? {
                event if free => return Some(event),
                // It says so again, after what else it has.
                WindowEvent::Ended | WindowEvent::Lost(_) => self.heard_out = true,
                event => self.behind.push_back(event),
            }
        }
    }

    /// Draw one batch of window events.
    fn draw_window_events(&mut self) {
        let cut = self.more;
        let mut incoming = 0;
        while incoming < BATCH
            && let Some(event) = self.next()
        {
            self.hear(event);
            self.caught_up();
            incoming += 1;
        }
        self.more = incoming == BATCH;
        // Only of a drained window: it hides unfinished text whose slice may yet be to draw.
        if (incoming > 0 || cut)
            && !self.more
            && self.behind.is_empty()
            && let DriverPhase::Live(live) = &mut self.run
        {
            let updates = live.picture.live_updates(&live.window);
            self.events.extend(updates);
        }
        self.flush();
    }

    fn hear(&mut self, event: WindowEvent) {
        let Some(live) = self.run.window() else {
            return;
        };
        let gone = |live: &OpenWindow| {
            (live.window.live_state(ROOT)).is_some_and(|state| state.vitals.gone.is_some())
        };
        match event {
            WindowEvent::Born(agent) => live.picture.born(agent),
            WindowEvent::Slice(commit) => self.slice(&commit),
            WindowEvent::Back { texts, lost, .. } => {
                self.return_unsent(texts, lost.then_some(UNREAD));
            }
            WindowEvent::Declined { why, back, .. } => {
                let finished = back.is_some() && !live.window.lives(ROOT);
                let why = if finished { FINISHED } else { &why };
                self.return_unsent(back.into_iter().collect(), Some(why));
            }
            // Of the end, with which it is not over yet.
            WindowEvent::Trouble(message) if gone(live) => {
                self.events.push(DesktopEvent::Failure { message });
                self.ending = Some(End::Failed);
            }
            WindowEvent::Fault(_, message) | WindowEvent::Trouble(message) => {
                let event = Event::error(&message);
                self.events.push(DesktopEvent::event(event, true));
            }
            WindowEvent::Gone(_, why) if !why.is_empty() => self.fail(why.join("\n")),
            WindowEvent::Gone(..)
            | WindowEvent::Certified
            | WindowEvent::LiveState
            | WindowEvent::Link
            | WindowEvent::Resumed(..) => {}
            WindowEvent::Ended => {
                if let Some((.., message)) = self.due.take() {
                    // Said though the run's own failure has ended the conversation.
                    self.events.push(DesktopEvent::Failure { message });
                    self.end(End::Failed);
                }
                self.end(End::Unknown);
                self.leave(true);
            }
            WindowEvent::Lost(_) => {
                let why = stopped(live);
                self.fail(why);
                self.leave(false);
            }
        }
    }

    fn slice(&mut self, commit: &Commit) {
        let live = match &mut self.run {
            DriverPhase::Live(live) => live,
            DriverPhase::Drawing(live, folders) => {
                self.events.extend(live.picture.slice(commit, false));
                for row in commit.records() {
                    if let Record::Control(Control::Briefed(brief)) = row.value() {
                        *folders = shared_folders(brief, self.mode);
                    }
                }
                return;
            }
            DriverPhase::Starting(_) | DriverPhase::Ended => return,
        };
        let asked = live.window.asked(commit);
        let changing = (live.window.log()).waits(ROOT, |verb| matches!(verb, Verb::Folder(_)));
        let drawn = live.picture.slice(commit, asked);
        let (mut updates, mut due, mut failed) = (Vec::new(), None, None);
        for row in commit.records() {
            match row.value() {
                // The outcome of the change says it, and the run must not end before that.
                Record::Forensic(Forensic::TeardownFailed { .. })
                    if commit.agent() == ROOT && changing => {}
                Record::Forensic(Forensic::TeardownFailed { failure }) => {
                    failed = Some(failure.clone());
                }
                _ if commit.agent() != ROOT => {}
                // Behind a settlement that is not certified it is not told.
                Record::Control(Control::JobOpened) if self.due.is_none() => {
                    let job = exarch::record::JobId::from(commit.number()).into();
                    updates.push(ConversationUpdate::JobBegan { job });
                }
                Record::Control(Control::JobSettled { job, stopped }) => {
                    let (job, stopped) = ((*job).into(), *stopped);
                    let said = vec![ConversationUpdate::JobDone { job, stopped }];
                    due = Some((said, uncertified("The job's record")));
                }
                Record::Control(Control::Briefed(brief)) => {
                    let folders = shared_folders(brief, self.mode);
                    let mut said = vec![ConversationUpdate::Folders { folders }];
                    let mut what = String::from("The record of the shared folders");
                    if let Some(outcome) = &brief.outcome {
                        let ours = asked.then(|| self.requests.pop_front()).flatten();
                        let (request, change) = ours.unzip();
                        if let Some(folder) = change.as_ref().and_then(|c| c.folder(brief)) {
                            what = format!("The record of the change to `{folder}`");
                        }
                        said.push(ConversationUpdate::FolderChanged {
                            request,
                            outcome: FolderOutcome::of(outcome, brief, self.desktop, self.mode),
                        });
                    }
                    due = Some((said, uncertified(&what)));
                }
                Record::Control(Control::ModelChanged { selected }) => {
                    let opening = selected.into();
                    updates.push(ConversationUpdate::ModelChanged { opening });
                }
                Record::Forensic(Forensic::EngineDisconnected { .. }) => {
                    failed = Some(stopped(live));
                }
                _ => {}
            }
        }
        if let Some((said, unsaved)) = due {
            live.window.sync(commit.number());
            self.due = Some((commit.number(), said, unsaved));
        }
        for update in updates {
            self.say(update);
        }
        self.events.extend(drawn);
        if let Some(why) = failed {
            self.fail(why);
        }
    }

    pub(super) fn fail(&mut self, message: String) {
        if self.ending.is_none() {
            self.events.push(DesktopEvent::Failure { message });
        }
        self.end(End::Failed);
    }

    /// End the exarchate, unless it is only left; its window is heard out, for words may still come
    /// back. One that has not greeted is given up.
    fn end(&mut self, how: End) {
        if self.ending.is_some() {
            return;
        }
        // Return prompts not yet sent to the exarchate.
        self.take_back();
        self.ending = Some(how);
        match self.run.window() {
            Some(_) if how == End::Left => {}
            Some(live) => {
                let _ = live.window.quit();
            }
            None => self.run = DriverPhase::Ended,
        }
    }

    /// Drop a window that is left, once whatever it sent is taken or has come back.
    fn drop_left(&mut self) {
        let settled = |live: &mut OpenWindow| live.window.unsettled().is_empty();
        let incoming = !self.more && self.behind.is_empty();
        if self.ending == Some(End::Left) && incoming && self.run.window().is_some_and(settled) {
            self.run = DriverPhase::Ended;
        }
    }

    /// Drop the window, and give back what no certified line bears; the rest is read when the
    /// conversation is opened again. If it was not `heard_out`, the agent may have read any of it.
    /// What was taken back and never certified goes last, so that it stands first in the composer.
    pub(super) fn leave(&mut self, heard_out: bool) {
        let (mut unread, mut unsure) = match mem::replace(&mut self.run, DriverPhase::Ended) {
            DriverPhase::Drawing(live, _) | DriverPhase::Live(live) => {
                live.window.into_unlogged(ROOT)
            }
            DriverPhase::Starting(_) | DriverPhase::Ended => Default::default(),
        };
        unread.extend(
            mem::take(&mut self.held)
                .into_iter()
                .filter_map(Request::into_words),
        );
        if !heard_out {
            unsure.append(&mut unread);
        }
        self.return_unsent(unread, None);
        let why = (!unsure.is_empty()).then_some(UNSURE);
        self.return_unsent(unsure, why);
        self.show_queue();
        self.flush();
    }
}
