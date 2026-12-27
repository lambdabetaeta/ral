//! Owns the window on the exarchate, the picture and what waits. Hears the user's asks and the
//! window's news; says `ConversationUpdate`s to the page.

use super::{Ask, End, FINISHED, Heard};
use crate::desktop_app::{DesktopApp, RuntimeMode};
use crate::page::messages::{
    ConversationUpdate, DesktopEvent, FolderChange, FolderOutcome, JobId, RequestId,
    SharedFolderDto, shared_folders,
};
use crate::page::narration::Picture;
use exarch::provider::Named;
use exarch::record::{AgentId, Commit, Control, Event, Forensic, Record, Verb};
use exarch::window::{ContextRewrite, News, Opening, Window};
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

const KILLED: &str = "The assistant was stopped while it started, perhaps for want of memory, or \
                      because this program was updated meanwhile. Close other programs, or open \
                      this one anew, and then send your message again.";

/// Of an exarchate that is gone, or whose shells are.
fn stopped(live: &Live) -> String {
    format!(
        "The assistant stopped, so this conversation cannot go on here. Open it again from the \
         list. (details in {})",
        live.window.run()
    )
}

fn uncertified(what: &str) -> String {
    format!("{what} could not be saved safely to disk, so the conversation has ended.")
}

enum Run {
    Starting(Box<Opening>),
    /// The window is replaying earlier events and retaining the latest folder list.
    Drawing(Box<Live>, Vec<SharedFolderDto>),
    Live(Box<Live>),
    Over,
}

struct Live {
    window: Window,
    picture: Picture,
}

impl Run {
    fn window(&mut self) -> Option<&mut Live> {
        match self {
            Self::Drawing(live, _) | Self::Live(live) => Some(live),
            Self::Starting(_) | Self::Over => None,
        }
    }
}

pub(super) struct Page<P> {
    publish: P,
    desktop: &'static DesktopApp,
    mode: RuntimeMode,
    run: Run,
    ending: Option<End>,
    held: Vec<Ask>,
    /// The changes this window asked, which are answered in that order.
    requests: VecDeque<(RequestId, FolderChange)>,
    /// Said once the log is certified through this line; the text, if it never is.
    due: Option<(u64, Vec<ConversationUpdate>, String)>,
    behind: VecDeque<News>,
    /// The window has no more news, and what is due will not be certified.
    heard_out: bool,
    /// The queue as last published.
    queue: Vec<String>,
    /// Drawn, and published with the next thing said.
    events: Vec<DesktopEvent>,
    /// The last batch may not have held all the news.
    more: bool,
}

impl<P: FnMut(ConversationUpdate)> Page<P> {
    pub(super) fn new(publish: P, desktop: &'static DesktopApp, mode: RuntimeMode) -> Self {
        Self {
            publish,
            desktop,
            mode,
            run: Run::Over,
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
            Ok(opening) => self.run = Run::Starting(Box::new(opening)),
            Err(why) => self.unbegun(why),
        }
    }

    /// Until the exarchate's last word.
    pub(super) fn run(&mut self, heard: &Receiver<Heard>) -> End {
        loop {
            if let (Run::Over, Some(end)) = (&self.run, self.ending) {
                return end;
            }
            self.take_in(heard);
            self.greeted();
            self.news();
            self.drop_left();
            self.show_queue();
        }
    }

    /// Wait until something is heard, unless there is more news, and take in all that lies there.
    fn take_in(&mut self, heard: &Receiver<Heard>) {
        let patience = if self.more {
            Duration::ZERO
        } else {
            Duration::MAX
        };
        let first = heard.recv_timeout(patience).ok();
        for heard in first.into_iter().chain(heard.try_iter()) {
            match heard {
                Heard::Ask(ask) => self.ask(ask),
                Heard::News => {}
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
    fn back(&mut self, texts: Vec<String>, why: Option<&str>) {
        if !texts.is_empty() || why.is_some() {
            let why = why.map(str::to_owned);
            self.say(ConversationUpdate::Back { texts, why });
        }
    }

    fn ask(&mut self, ask: Ask) {
        if let Some(end) = self.ending {
            if let Ask::Say(text) = ask {
                self.back(vec![text], end.why_unsent());
            }
            return;
        }
        match ask {
            Ask::Say(_) | Ask::Change(..) | Ask::Accounts(_)
                if !matches!(self.run, Run::Live(_)) =>
            {
                self.held.push(ask);
            }
            Ask::Say(text) => self.message(text),
            Ask::Change(request, change) => self.change(request, change),
            Ask::Recall => self.recall(),
            Ask::Stop(job) => self.stop(job),
            Ask::Rewind(turn) => self.rewind(turn),
            Ask::Model(named) => self.model(named),
            Ask::Accounts(gone) => {
                if let Run::Live(live) = &mut self.run {
                    live.window.accounts(gone);
                }
            }
            Ask::End => self.end(End::Wished),
            Ask::Leave => self.end(End::Left),
        }
    }

    fn message(&mut self, text: String) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        if live.window.rewinding(ROOT) {
            self.back(vec![text], Some(REWINDING));
        } else {
            live.window.post(ROOT, text);
        }
    }

    fn change(&mut self, request: RequestId, change: FolderChange) {
        if let Run::Live(live) = &mut self.run {
            self.requests.push_back((request, change.clone()));
            live.window.folder(ROOT, change.into());
        }
    }

    fn recall(&mut self) {
        if let Run::Live(live) = &mut self.run {
            live.window.recall(ROOT);
        }
        self.take_back();
    }

    /// A Stop for a job that is over does nothing.
    fn stop(&mut self, job: JobId) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        if live.window.seen().job(ROOT) == Some(job.into()) {
            live.window.stop(ROOT);
        }
    }

    fn rewind(&mut self, turn: u64) {
        let refused = match &mut self.run {
            Run::Live(live) if !live.window.waiting(ROOT).is_empty() => WAITING,
            Run::Live(live) if !live.window.seen().at_rest(ROOT) => WORKING,
            Run::Live(live) => {
                return live.window.rewrite(ROOT, ContextRewrite::Rewind(turn));
            }
            _ => STARTING,
        };
        self.back(Vec::new(), Some(refused));
    }

    fn model(&mut self, named: Named) {
        match &mut self.run {
            Run::Live(live) => live.window.model(ROOT, named),
            _ => self.back(Vec::new(), Some(UNREADY)),
        }
    }

    /// Give the held words back; the changes stay.
    fn take_back(&mut self) {
        let said = |held: &mut Ask| matches!(held, Ask::Say(_));
        let texts = (self.held.extract_if(.., said))
            .filter_map(Ask::into_words)
            .collect();
        self.back(texts, None);
    }

    /// Open the window, once there is one.
    fn greeted(&mut self) {
        let opening = match mem::replace(&mut self.run, Run::Over) {
            Run::Starting(opening) => opening,
            other => return self.run = other,
        };
        match opening.poll() {
            Err(opening) => self.run = Run::Starting(opening),
            Ok(Ok(window)) => {
                let picture = Picture::new(ROOT);
                self.run = Run::Drawing(Box::new(Live { window, picture }), Vec::new());
            }
            // Its program went without a word.
            Ok(Err(why)) if why.kind() == io::ErrorKind::UnexpectedEof => {
                self.unbegun(KILLED.into());
            }
            Ok(Err(why)) => self.unbegun(why.to_string()),
        }
    }

    fn unbegun(&mut self, why: String) {
        self.fail(why);
        self.leave(true);
    }

    /// Say what there is now, and then what was asked meanwhile.
    fn caught_up(&mut self) {
        let (mut live, folders) = match mem::replace(&mut self.run, Run::Over) {
            Run::Drawing(live, folders) if self.ending.is_none() && live.window.caught_up() => {
                (live, folders)
            }
            other => return self.run = other,
        };
        let (seen, line) = (live.window.seen(), live.window.seen().written().commit);
        let opening = seen.selected(ROOT).expect("a root has a model").into();
        let run = live.window.run().to_owned();
        let job = seen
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
        self.run = Run::Live(live);
        // An account that is gone is not to have the first words.
        self.held
            .sort_by_key(|ask| !matches!(ask, Ask::Accounts(_)));
        // Words in a row are one prompt.
        let mut asks = Vec::new();
        for ask in mem::take(&mut self.held) {
            match (asks.last_mut(), ask) {
                (Some(Ask::Say(words)), Ask::Say(more)) => {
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
    fn waiting(&mut self) -> Vec<String> {
        let live = self.run.window();
        let mut messages = live.map_or_default(|live| live.window.waiting(ROOT));
        messages.extend(self.held.iter().filter_map(|held| match held {
            Ask::Say(text) => Some(text.clone()),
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

    /// The next news. What follows a line that is due waits for its certificate, or the last news.
    fn next(&mut self) -> Option<News> {
        loop {
            let window = &mut self.run.window()?.window;
            if let Some((_, due, _)) = self.due.take_if(|(line, ..)| window.certified(*line)) {
                self.tell(due);
                continue;
            }
            let free = self.due.is_none() || self.heard_out;
            if free && let Some(news) = self.behind.pop_front() {
                return Some(news);
            }
            match window.within(Duration::ZERO)? {
                news if free => return Some(news),
                // It says so again, after what else it has.
                News::Over | News::Lost(_) => self.heard_out = true,
                news => self.behind.push_back(news),
            }
        }
    }

    /// The news there is, up to a batch, on the page at once.
    fn news(&mut self) {
        let cut = self.more;
        let mut heard = 0;
        while heard < BATCH
            && let Some(news) = self.next()
        {
            self.hear(news);
            self.caught_up();
            heard += 1;
        }
        self.more = heard == BATCH;
        // Only of a drained window: it hides unfinished text whose slice may yet be to draw.
        if (heard > 0 || cut)
            && !self.more
            && self.behind.is_empty()
            && let Run::Live(live) = &mut self.run
        {
            let now = live.picture.present(&live.window);
            self.events.extend(now);
        }
        self.flush();
    }

    fn hear(&mut self, news: News) {
        let Some(live) = self.run.window() else {
            return;
        };
        let gone =
            |live: &Live| (live.window.present(ROOT)).is_some_and(|now| now.vitals.gone.is_some());
        match news {
            News::Born(agent) => live.picture.born(agent),
            News::Slice(commit) => self.slice(&commit),
            News::Back { texts, lost, .. } => self.back(texts, lost.then_some(UNREAD)),
            News::Declined { why, back, .. } => {
                let finished = back.is_some() && !live.window.lives(ROOT);
                let why = if finished { FINISHED } else { &why };
                self.back(back.into_iter().collect(), Some(why));
            }
            // Of the end, with which it is not over yet.
            News::Trouble(message) if gone(live) => {
                self.events.push(DesktopEvent::Failure { message });
                self.ending = Some(End::Failed);
            }
            News::Fault(_, message) | News::Trouble(message) => {
                let event = Event::error(&message);
                self.events.push(DesktopEvent::event(event, true));
            }
            News::Gone(_, why) if !why.is_empty() => self.fail(why.join("\n")),
            News::Gone(..) | News::Certified | News::Present | News::Resumed(..) => {}
            News::Over => {
                if let Some((.., message)) = self.due.take() {
                    // Said though the run's own failure has ended the conversation.
                    self.events.push(DesktopEvent::Failure { message });
                    self.end(End::Failed);
                }
                self.end(End::Unexplained);
                self.leave(true);
            }
            News::Lost(_) => {
                let why = stopped(live);
                self.fail(why);
                self.leave(false);
            }
        }
    }

    fn slice(&mut self, commit: &Commit) {
        let live = match &mut self.run {
            Run::Live(live) => live,
            Run::Drawing(live, folders) => {
                self.events.extend(live.picture.slice(commit, false));
                for row in commit.records() {
                    if let Record::Control(Control::Briefed(brief)) = row.value() {
                        *folders = shared_folders(brief, self.mode);
                    }
                }
                return;
            }
            Run::Starting(_) | Run::Over => return,
        };
        let asked = live.window.asked(commit);
        let changing = (live.window.seen()).waits(ROOT, |verb| matches!(verb, Verb::Folder(_)));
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
            Some(live) => live.window.quit(),
            None => self.run = Run::Over,
        }
    }

    /// Drop a window that is left, once whatever it sent is taken or has come back.
    fn drop_left(&mut self) {
        let settled = |live: &mut Live| live.window.unsettled().is_empty();
        let heard = !self.more && self.behind.is_empty();
        if self.ending == Some(End::Left) && heard && self.run.window().is_some_and(settled) {
            self.run = Run::Over;
        }
    }

    /// Drop the window, and give back what still waits. If it was not `heard_out`, the agent may
    /// have read any of it. What was taken back and never certified goes last, so that it stands
    /// first in the composer.
    pub(super) fn leave(&mut self, heard_out: bool) {
        let mut waiting = self.waiting();
        self.held.clear();
        let mut unsure = match mem::replace(&mut self.run, Run::Over) {
            Run::Drawing(live, _) | Run::Live(live) => live.window.into_uncertified(),
            Run::Starting(_) | Run::Over => Vec::new(),
        };
        if !heard_out {
            unsure.append(&mut waiting);
        }
        self.back(waiting, None);
        let why = (!unsure.is_empty()).then_some(UNSURE);
        self.back(unsure, why);
        self.show_queue();
        self.flush();
    }
}
