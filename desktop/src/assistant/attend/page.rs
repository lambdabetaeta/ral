//! The page's side: owns the window on the run, the picture and what waits, and never blocks.
//! Hears the user's asks, the host's `Done` and the window's news; says `ConversationUpdate`s to
//! the page.

use super::words::{Ask, Begun, Done, End, FINISHED, Heard};
use crate::product::{Product, RuntimeMode};
use crate::seam::narration::Picture;
use crate::wire::{
    ConversationUpdate, DesktopEvent, FolderChange, FolderOutcome, JobId, Opening, RequestId,
    tenures,
};
use exarch::host::EngineLost;
use exarch::provider::Pick;
use exarch::record::{AgentId, Commit, Control, Event, Forensic, Record};
use exarch::window::{News, Rewrite, Window};
use ral_core::own::OwnDir;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::mem;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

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

fn uncertified(what: &str) -> String {
    format!("{what} could not be saved safely to disk, so the conversation has ended.")
}

enum Run {
    Starting(Sender<Infallible>),
    Live(Box<Live>),
    Over,
}

/// The window is declared before `_stay`, whose loss lets the host end.
struct Live {
    window: Window,
    root: AgentId,
    run_dir: OwnDir,
    product: &'static Product,
    mode: RuntimeMode,
    picture: Picture,
    _stay: Sender<Infallible>,
}

pub(super) struct Page<P> {
    publish: P,
    run: Run,
    ending: Option<End>,
    /// The host has said its last word.
    over: bool,
    held: Vec<Ask>,
    /// Changes are answered in the order asked.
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
    pub(super) fn new(publish: P, stay: Sender<Infallible>) -> Self {
        Self {
            publish,
            run: Run::Starting(stay),
            ending: None,
            over: false,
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

    /// Until the host's last word.
    pub(super) fn run(&mut self, heard: &Receiver<Heard>) -> End {
        loop {
            if self.over
                && let Some(end) = self.ending
            {
                return end;
            }
            self.take_in(heard);
            self.news();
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
                Heard::Done(done) => self.done(done),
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
            Ask::Say(_) | Ask::Change(..) if matches!(self.run, Run::Starting(_)) => {
                self.held.push(ask);
            }
            Ask::Say(text) => self.message(text),
            Ask::Change(request, change) => self.change(request, change),
            Ask::Recall => self.recall(),
            Ask::Stop(job) => self.stop(job),
            Ask::Rewind(turn) => self.rewind(turn),
            Ask::Model(pick) => self.model(&pick),
            Ask::End => self.end(End::Wished),
        }
    }

    fn message(&mut self, text: String) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        if live.window.rewinding(live.root) {
            self.back(vec![text], Some(REWINDING));
        } else {
            live.window.post(live.root, text);
        }
    }

    fn change(&mut self, request: RequestId, change: FolderChange) {
        if let Run::Live(live) = &mut self.run {
            self.requests.push_back((request, change.clone()));
            live.window.folder(live.root, change.into());
        }
    }

    fn recall(&mut self) {
        if let Run::Live(live) = &mut self.run {
            live.window.recall(live.root);
        }
        self.take_back();
    }

    /// A Stop for a job that is over does nothing.
    fn stop(&mut self, job: JobId) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        if live.window.seen().job(live.root) == Some(job.into()) {
            live.window.stop(live.root);
        }
    }

    fn rewind(&mut self, turn: u64) {
        let refused = match &mut self.run {
            Run::Live(live) if !live.window.waiting(live.root).is_empty() => WAITING,
            Run::Live(live) if !live.window.seen().at_rest(live.root) => WORKING,
            Run::Live(live) => {
                return live.window.rewrite(live.root, Rewrite::Rewind(turn));
            }
            Run::Starting(_) | Run::Over => STARTING,
        };
        self.back(Vec::new(), Some(refused));
    }

    fn model(&mut self, pick: &Pick) {
        match &mut self.run {
            Run::Live(live) => live.window.model(live.root, pick),
            Run::Starting(_) | Run::Over => self.back(Vec::new(), Some(UNREADY)),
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

    fn done(&mut self, done: Done) {
        match done {
            Done::Begun(begun) => self.begun(*begun),
            Done::Over(ended) => self.over(ended),
        }
    }

    fn begun(&mut self, begun: Begun) {
        let Run::Starting(stay) = mem::replace(&mut self.run, Run::Over) else {
            return;
        };
        let Begun {
            window,
            root,
            run_dir,
            opening,
            product,
            mode,
        } = begun;
        let live = Live {
            window,
            root,
            run_dir,
            product,
            mode,
            picture: Picture::new(root),
            _stay: stay,
        };
        // One ended while it started is dropped here, for the host waits for its window.
        if self.ending.is_none() {
            self.run = Run::Live(Box::new(live));
            self.say(ConversationUpdate::Opening { opening });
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

    fn over(&mut self, ended: Result<(), String>) {
        self.over = true;
        if ended.is_err() {
            self.ending = Some(End::Failed);
        }
        // With no end asked for, only a stopped start ends so.
        let _ = self.ending.get_or_insert(End::Wished);
        self.leave(true);
        if let Err(message) = ended {
            self.events.push(DesktopEvent::Failure { message });
        }
        self.flush();
    }

    /// The messages not yet taken up, oldest first.
    fn waiting(&self) -> Vec<String> {
        let mut messages = match &self.run {
            Run::Live(live) => live.window.waiting(live.root),
            Run::Starting(_) | Run::Over => Vec::new(),
        };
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
            let Run::Live(live) = &mut self.run else {
                return None;
            };
            let window = &mut live.window;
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
        let Run::Live(live) = &mut self.run else {
            return;
        };
        match news {
            News::Born(agent) => live.picture.born(agent),
            News::Slice(commit) => self.slice(&commit),
            News::Back { texts, lost, .. } => self.back(texts, lost.then_some(UNREAD)),
            News::Declined { why, back, .. } => {
                let finished = back.is_some() && !live.window.lives(live.root);
                let why = if finished { FINISHED } else { &why };
                self.back(back.into_iter().collect(), Some(why));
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
            News::Lost(why) => {
                self.fail(why);
                self.leave(false);
            }
        }
    }

    fn slice(&mut self, commit: &Commit) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        let drawn = live.picture.slice(commit);
        let (mut updates, mut due, mut failed) = (Vec::new(), None, None);
        for row in commit.records() {
            match row.value() {
                // The outcome of the change says it, and the run must not end before that.
                Record::Forensic(Forensic::TeardownFailed { .. })
                    if commit.agent() == live.root && !self.requests.is_empty() => {}
                Record::Forensic(Forensic::TeardownFailed { failure }) => {
                    failed = Some(failure.clone());
                }
                _ if commit.agent() != live.root => {}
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
                    let tenures = tenures(brief, live.mode);
                    let mut said = vec![ConversationUpdate::Folders { tenures }];
                    let mut what = String::from("The record of the shared folders");
                    if let Some(outcome) = &brief.outcome {
                        let (request, change) = self.requests.pop_front().unzip();
                        if let Some(folder) = change.as_ref().and_then(|c| c.folder(brief)) {
                            what = format!("The record of the change to `{folder}`");
                        }
                        said.push(ConversationUpdate::FolderChanged {
                            request,
                            outcome: FolderOutcome::of(outcome, brief, live.product, live.mode),
                        });
                    }
                    due = Some((said, uncertified(&what)));
                }
                Record::Control(Control::ModelChanged { selected }) => {
                    let opening = Opening::from(selected);
                    updates.push(ConversationUpdate::ModelChanged { opening });
                }
                Record::Forensic(Forensic::EngineDisconnected { cause }) => {
                    failed = Some(EngineLost::running(cause, &live.run_dir).to_string());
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

    /// End the run; its window is heard out, for words may still come back.
    fn end(&mut self, how: End) {
        if self.ending.is_some() {
            return;
        }
        // What the run never had comes back at once.
        self.take_back();
        self.ending = Some(how);
        if let Run::Live(live) = &mut self.run {
            live.window.quit();
        }
    }

    /// Drop the window and `_stay`, so that the host may end, and give back what still
    /// waits. If the window was not `heard_out`, the agent may have read any of it. What was taken
    /// back and never certified goes last, so that it stands first in the composer.
    pub(super) fn leave(&mut self, heard_out: bool) {
        let mut waiting = self.waiting();
        self.held.clear();
        let mut unsure = match mem::replace(&mut self.run, Run::Over) {
            Run::Live(live) => live.window.into_uncertified(),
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
