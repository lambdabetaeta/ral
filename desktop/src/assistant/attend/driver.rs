//! Owns the window on the exarchate, the picture and what waits. Hears the user's asks and the
//! window's news; says `ConversationUpdate`s to the page.

use super::{End, FINISHED, InboxMessage, Location, Request};
use crate::assistant::menu;
use crate::desktop_app::DesktopApp;
use crate::page::messages::{
    ConversationUpdate, FolderChange, FolderOutcome, FolderRequestId, JobId, PageBlock,
    SharedFolderDto, shared_folders,
};
use crate::page::page_view::{PageView, ROOT};
use exarch::provider::PickByName;
use exarch::record::{Commit, Control, Forensic, Record, Transcript, UserMessage};
use exarch::window::{AgentCommand, Answer, Opening, Question, Window, WindowEvent};
use ral_core::syntax::quoted_any;
use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::time::Duration;
use std::{io, mem};

/// The news taken in before the inbox is looked at again.
const BATCH: usize = 64;

const REWINDING: &str = "The conversation is being rewound, so this message was not sent. \
                         Send it again once the rewind is made or refused.";
const STARTING: &str = "The assistant is still starting up; nothing was rewound.";
const WAITING: &str = "Messages are waiting to be sent, so nothing was rewound. \
                       Take them back with Edit, or let them run, then rewind.";
const WORKING: &str = "The assistant is still working, so nothing was rewound. \
                       Stop it or let it finish, then rewind.";
const NO_LINK: &str = "Not sent: there is no link.";
const CLOSING: &str = "The conversation is closing, so its folders stay as they are. Open it again \
                       to change them.";
const NOT_TOLD: &str = "This conversation was not told to end: there is no link. Once there is \
                        one, open it again from the list and end it.";
const UNREADY: &str = "The assistant is still starting up; try switching models once it is ready.";
const UNREAD: &str = "The assistant ended before it had read this message.";
pub(super) const UNSURE: &str = "The conversation broke off, so whether the assistant has read \
                                 this message cannot be confirmed. Review what happened before \
                                 you send it again.";

const KILLED: &str = "The assistant was just ending, or was stopped while it started, perhaps for \
                      want of memory, or because this program was updated meanwhile. Open the \
                      conversation again; if that does not help, close other programs, or open \
                      this one anew. Then send your message again.";

/// Of an exarchate that is gone, or whose shells are; elsewhere also `why`.
fn stopped(live: &OpenWindow, location: &Location, why: &str) -> String {
    let dir = live.window.dir();
    match location {
        Location::Here(_) => format!(
            "The assistant stopped, so this conversation cannot go on here. Open it again from \
             the list. (details in {dir})"
        ),
        Location::Elsewhere { place, .. } => format!(
            "{why}\nIf {place} no longer lists the conversation, go on with it by typing there: \
             exarch --resume {}",
            quoted_any(dir)
        ),
    }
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
    location: Location,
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
    /// The job last said to have begun: a `/clear` ends it without a settlement.
    job: Option<JobId>,
    /// More window events may remain after the last batch.
    more: bool,
}

impl<P: FnMut(ConversationUpdate)> ConversationDriver<P> {
    pub(super) fn new(publish: P, desktop: &'static DesktopApp, location: Location) -> Self {
        Self {
            publish,
            desktop,
            location,
            run: DriverPhase::Ended,
            ending: None,
            held: Vec::new(),
            requests: VecDeque::new(),
            due: None,
            behind: VecDeque::new(),
            heard_out: false,
            queue: Vec::new(),
            job: None,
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

    /// Say what has changed of the picture.
    fn flush(&mut self) {
        let news = self.run.window().and_then(|live| live.picture.news());
        let Some((mut keep, put)) = news else {
            return;
        };
        // Pictures are long as JavaScript text, so a message ends after each run of them.
        let picture = |(_, block): &(usize, PageBlock)| matches!(block, PageBlock::Picture { .. });
        for batch in put.chunk_by(|a, b| !picture(a) || picture(b)) {
            let blocks = batch.to_vec();
            (self.publish)(ConversationUpdate::Blocks { keep, blocks });
            keep = batch.last().map_or(keep, |(at, _)| keep.max(at + 1));
        }
    }

    /// `messages` are the composer's again; `why`, if that was not asked for.
    fn return_unsent(&mut self, messages: Vec<UserMessage>, why: Option<&str>) {
        if !messages.is_empty() || why.is_some() {
            let why = why.map(str::to_owned);
            self.say(ConversationUpdate::Back { messages, why });
        }
    }

    fn ask(&mut self, ask: Request) {
        if let Some(end) = self.ending {
            return match ask {
                Request::Send(message) => self.return_unsent(vec![message], end.why_unsent()),
                Request::Change(request, _) => self.say(ConversationUpdate::FolderChanged {
                    request: Some(request),
                    outcome: FolderOutcome::Refused {
                        message: CLOSING.into(),
                    },
                }),
                _ => {}
            };
        }
        match ask {
            Request::End => self.end(End::ByUser),
            Request::Leave => self.end(End::Left),
            // Its keys are those of its own machine.
            Request::Accounts(_) if self.elsewhere() => {}
            ask if self.unlinked() => {
                let words = ask.into_words().into_iter().collect();
                self.return_unsent(words, Some(NO_LINK));
            }
            Request::Send(_) | Request::Change(..) | Request::Accounts(_)
                if !matches!(self.run, DriverPhase::Live(_)) =>
            {
                self.held.push(ask);
            }
            Request::Send(message) => self.message(message),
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
        }
    }

    const fn elsewhere(&self) -> bool {
        matches!(self.location, Location::Elsewhere { .. })
    }

    fn unlinked(&mut self) -> bool {
        (self.run.window()).is_some_and(|live| live.window.lost_link().is_some())
    }

    fn message(&mut self, message: UserMessage) {
        let DriverPhase::Live(live) = &mut self.run else {
            return;
        };
        if live.window.rewinding(ROOT) {
            self.return_unsent(vec![message], Some(REWINDING));
        } else {
            live.window.post(ROOT, message);
        }
    }

    fn change(&mut self, request: FolderRequestId, change: FolderChange) {
        if let DriverPhase::Live(live) = &mut self.run {
            self.requests.push_back((request, change.clone()));
            live.window
                .command(ROOT, AgentCommand::Folder(change.into()));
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
            DriverPhase::Live(live) if !live.window.log().is_quiesced(ROOT) => WORKING,
            DriverPhase::Live(live) => {
                return live.window.command(ROOT, AgentCommand::Rewind(turn));
            }
            _ => STARTING,
        };
        self.return_unsent(Vec::new(), Some(refused));
    }

    fn model(&mut self, named: PickByName) {
        match &mut self.run {
            DriverPhase::Live(live) => live.window.command(ROOT, AgentCommand::Model(named)),
            _ => self.return_unsent(Vec::new(), Some(UNREADY)),
        }
    }

    /// Give the held words back; the changes stay.
    fn take_back(&mut self) {
        let said = |held: &mut Request| matches!(held, Request::Send(_));
        let words = (self.held.extract_if(.., said))
            .filter_map(Request::into_words)
            .collect();
        self.return_unsent(words, None);
    }

    /// Open the window, once there is one.
    fn greeted(&mut self) {
        let opening = match mem::replace(&mut self.run, DriverPhase::Ended) {
            DriverPhase::Starting(opening) => opening,
            other => return self.run = other,
        };
        match opening.poll() {
            Err(opening) => self.run = DriverPhase::Starting(opening),
            Ok(Ok(mut window)) => {
                window.in_one_place();
                let run = (!self.elsewhere()).then(|| window.dir().to_owned());
                let picture = PageView::new(run);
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
        let run = live.window.dir().to_owned();
        self.job = log.job(ROOT).map(JobId::from);
        let job = self.job.map(|job| ConversationUpdate::JobBegan { job });
        let said = [
            ConversationUpdate::Opening { opening, run },
            ConversationUpdate::Folders { folders },
        ];
        if self.elsewhere() {
            live.window.ask(0, Question::Models);
        }
        live.window.sync(line);
        self.due = Some((
            line,
            said.into_iter().chain(job).collect(),
            uncertified("The conversation's record"),
        ));
        self.run = DriverPhase::Live(live);
        // Before any words are sent.
        self.leave_to_a_terminal();
        // An account that is gone is not to have the first words.
        self.held
            .sort_by_key(|ask| !matches!(ask, Request::Accounts(_)));
        // Words in a row are one prompt.
        let mut asks = Vec::new();
        for ask in mem::take(&mut self.held) {
            match (asks.last_mut(), ask) {
                (Some(Request::Send(words)), Request::Send(more))
                    if words.pictures.is_empty() && more.pictures.is_empty() =>
                {
                    words.text.push('\n');
                    words.text.push_str(&more.text);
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
        if let DriverPhase::Live(live) = &self.run {
            return live.window.waiting(ROOT);
        }
        let words = self.held.iter().filter_map(|held| match held {
            Request::Send(message) => Some(message.to_string()),
            _ => None,
        });
        words.collect()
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
                // No certification comes without a link.
                WindowEvent::Link => return Some(WindowEvent::Link),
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
        self.flush();
        // Only of a drained window: the slice of unfinished text may yet be to draw.
        if (incoming > 0 || cut) && !self.more && self.behind.is_empty() {
            self.show_live();
        }
        self.leave_to_a_terminal();
    }

    fn show_live(&mut self) {
        if let DriverPhase::Live(live) = &mut self.run
            && let Some(now) = live.picture.live(&live.window)
        {
            self.say(ConversationUpdate::Live { now });
        }
    }

    /// The page shows the first agent alone, so one elsewhere that needs more is left.
    fn leave_to_a_terminal(&mut self) {
        if let (Location::Elsewhere { place, run }, DriverPhase::Live(live)) =
            (&self.location, &self.run)
            && !live.window.log().only_root(ROOT)
        {
            self.fail(format!(
                "This app shows the first session alone, and here it has another beside it. In a \
                 terminal, type: exarch attach {run} --at {}",
                quoted_any(place)
            ));
        }
    }

    fn hear(&mut self, event: WindowEvent) {
        let Some(live) = self.run.window() else {
            return;
        };
        let gone = |live: &OpenWindow| {
            (live.window.live_state(ROOT)).is_some_and(|state| state.vitals.gone.is_some())
        };
        match event {
            WindowEvent::Slice(commit) => self.slice(&commit),
            WindowEvent::Back { messages, lost, .. } => {
                self.return_unsent(messages, lost.then_some(UNREAD));
            }
            WindowEvent::Declined { why, back, .. } => {
                let finished = back.is_some() && !live.window.lives(ROOT);
                let why = if finished { FINISHED } else { &why };
                self.return_unsent(back.into_iter().collect(), Some(why));
            }
            // Of the end, with which it is not over yet.
            WindowEvent::Trouble(message) if gone(live) => {
                self.say(ConversationUpdate::Failure { message });
                let _ = self.ending.get_or_insert(End::Failed);
            }
            WindowEvent::Fault(_, message) | WindowEvent::Trouble(message) => {
                live.picture.error(&message);
            }
            // A helper's failure to end its shell does not end the conversation.
            WindowEvent::Gone(ROOT, why) if !why.is_empty() => self.fail(why.join("\n")),
            WindowEvent::Link => {
                let away = live.window.lost_link().map(str::to_owned);
                // Without a link it asks nothing.
                live.window.ask(0, Question::Models);
                if away.is_some() {
                    self.take_back();
                }
                self.say(ConversationUpdate::Link { away });
            }
            WindowEvent::Answer(_, Answer::Models(accounts)) => {
                self.say(ConversationUpdate::Models {
                    menu: menu::menu_of(accounts),
                });
            }
            WindowEvent::Born(_)
            | WindowEvent::Gone(..)
            | WindowEvent::Certified
            | WindowEvent::LiveState
            | WindowEvent::Answer(..)
            | WindowEvent::Resumed(..) => {}
            WindowEvent::Ended => {
                if let Location::Elsewhere { .. } = self.location {
                    let why = stopped(live, &self.location, "This conversation was closed.");
                    self.fail(why);
                }
                if let Some((.., message)) = self.due.take() {
                    // Said though the exarchate's own failure has ended the conversation.
                    self.say(ConversationUpdate::Failure { message });
                    self.end(End::Failed);
                }
                self.end(End::Unknown);
                self.leave(true);
            }
            WindowEvent::Lost(why) => {
                let why = stopped(live, &self.location, &why);
                if self.ending == Some(End::ByUser)
                    && let Location::Elsewhere { place, .. } = &self.location
                {
                    let why = format!(
                        "The link went before the conversation said that it had ended. Whether \
                         it has, the list of {place} says."
                    );
                    self.return_unsent(Vec::new(), Some(&why));
                }
                self.fail(why);
                self.leave(false);
            }
        }
    }

    fn slice(&mut self, commit: &Commit) {
        let live = match &mut self.run {
            DriverPhase::Live(live) => live,
            DriverPhase::Drawing(live, folders) => {
                live.picture.slice(commit);
                for row in commit.records() {
                    if let Record::Control(Control::Briefed(brief)) = row.value()
                        && let Location::Here(mode) = self.location
                    {
                        *folders = shared_folders(brief, mode);
                    }
                }
                return;
            }
            DriverPhase::Starting(_) | DriverPhase::Ended => return,
        };
        let asked = live.window.asked(commit);
        let changing =
            (live.window.log()).waits(ROOT, |command| matches!(command, AgentCommand::Folder(_)));
        let (mut updates, mut due, mut failed, mut rewound) = (Vec::new(), None, None, None);
        let done = |job, stopped| {
            let said = vec![ConversationUpdate::JobDone { job, stopped }];
            (said, uncertified("The job's record"))
        };
        for row in commit.records() {
            match row.value() {
                // The page shows the first agent alone, and a helper ends no conversation.
                _ if commit.agent() != ROOT => {}
                // The outcome of the change says it, and the exarchate must not end before that.
                Record::Forensic(Forensic::TeardownFailed { .. }) if changing => {}
                Record::Forensic(Forensic::TeardownFailed { failure }) => {
                    failed = Some(failure.clone());
                }
                // Looked up while they are there.
                Record::Transcript(Transcript::Rewound { anchor }) if asked => {
                    rewound = live.picture.prompt(*anchor);
                }
                // Behind a settlement that is not certified it is not told.
                Record::Control(Control::JobOpened) if self.due.is_none() => {
                    let job = exarch::record::JobId::from(commit.number()).into();
                    self.job = Some(job);
                    updates.push(ConversationUpdate::JobBegan { job });
                }
                Record::Control(Control::JobSettled { job, stopped }) => {
                    self.job = None;
                    due = Some(done((*job).into(), *stopped));
                }
                Record::Control(Control::Cleared) if let Some(job) = self.job.take() => {
                    due = Some(done(job, false));
                }
                // The page shows no folders of one elsewhere.
                Record::Control(Control::Briefed(brief))
                    if let Location::Here(mode) = self.location =>
                {
                    let folders = shared_folders(brief, mode);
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
                            outcome: FolderOutcome::of(outcome, brief, self.desktop, mode),
                        });
                    }
                    due = Some((said, uncertified(&what)));
                }
                Record::Control(Control::ModelChanged { selected }) => {
                    let opening = selected.into();
                    updates.push(ConversationUpdate::ModelChanged { opening });
                }
                Record::Forensic(Forensic::EngineDisconnected { .. }) => {
                    let why = "The assistant's shell stopped.";
                    failed = Some(stopped(live, &self.location, why));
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
        if let Some(live) = self.run.window() {
            live.picture.slice(commit);
        }
        self.return_unsent(rewound.into_iter().collect(), None);
        if let Some(why) = failed {
            self.fail(why);
        }
    }

    pub(super) fn fail(&mut self, message: String) {
        if self.ending.is_none() {
            self.say(ConversationUpdate::Failure { message });
        }
        self.end(End::Failed);
    }

    /// Whether the exarchate goes on without this window. One elsewhere, where other windows may
    /// be at work, ends only at the user's word.
    fn leaves(&self, how: End) -> bool {
        how == End::Left || (how != End::ByUser && self.elsewhere())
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
        let leaves = self.leaves(how);
        match self.run.window() {
            Some(_) if leaves => {}
            Some(live) => {
                if !live.window.quit() {
                    self.ending = Some(End::Left);
                    self.return_unsent(Vec::new(), Some(NOT_TOLD));
                }
            }
            None => self.run = DriverPhase::Ended,
        }
    }

    /// Drop a window that is left, once whatever it sent is taken or has come back, or at once if
    /// there is no link.
    fn drop_left(&mut self) {
        if self.more || !self.ending.is_some_and(|how| self.leaves(how)) {
            return;
        }
        let settled = |live: &mut OpenWindow| live.window.unsettled().is_empty();
        if self.unlinked() {
            // What waits here for a certification may hold words.
            while let Some(event) = self.behind.pop_front() {
                self.hear(event);
            }
            self.leave(false);
        } else if self.behind.is_empty() && self.run.window().is_some_and(settled) {
            self.run = DriverPhase::Ended;
        }
    }

    /// Drop the window, and give back what no certified line bears; the rest is read when the
    /// conversation is opened again. If it was not `heard_out`, the agent may have read any of it.
    /// What was taken back and never certified goes last, so that it stands first in the composer.
    pub(super) fn leave(&mut self, heard_out: bool) {
        self.flush();
        self.show_live();
        let (mut unread, mut unsure, others) = match mem::replace(&mut self.run, DriverPhase::Ended)
        {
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
        if !heard_out && !others.is_empty() {
            let why = format!("Whether this was done is not known: {}.", others.join("; "));
            self.return_unsent(Vec::new(), Some(&why));
        }
        self.show_queue();
    }
}
