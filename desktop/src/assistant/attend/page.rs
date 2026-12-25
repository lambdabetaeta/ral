//! The page's side: owns the window on the run, the picture and what waits, and never blocks.
//! Hears the user's asks, the host's `Done` and the window's news; says `Chore`s to the host's
//! side and `ConversationUpdate`s to the page.

use super::words::{Ask, Begun, Chore, Done, End, Heard};
use crate::seam::narration::Picture;
use crate::wire::{
    ConversationUpdate, DesktopEvent, FolderChange, FolderOutcome, JobId, Opening, RequestId,
    TenureDto,
};
use exarch::host::EngineLost;
use exarch::record::{AgentId, Commit, Control, Forensic, Record};
use exarch::window::{News, Rewrite, Window};
use ral_core::own::OwnDir;
use std::collections::VecDeque;
use std::mem;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

/// How long until a change that found an agent at work is asked again.
const AGAIN: Duration = Duration::from_millis(100);
/// The news taken in before the inbox is looked at again.
const BATCH: usize = 64;

const UNREVIEWED: &str = "The job was recorded but could not be certified, so its changes were \
                          not reviewed.";
const REWINDING: &str = "The conversation is being rewound, so this message was not sent. \
                         Send it again once the rewind is made or refused.";
const STARTING: &str = "The assistant is still starting up; nothing was rewound.";
const WAITING: &str = "Messages are waiting to be sent, so nothing was rewound. \
                       Take them back with Edit, or let them run, then rewind.";
const WORKING: &str = "The assistant is still working, so nothing was rewound. \
                       Stop it or let it finish, then rewind.";
const UNREAD: &str = "The assistant ended before it had read this message.";
const FINISHED: &str = "The assistant has finished; this message was not sent.";
const UNSURE: &str = "The conversation broke off, so whether the assistant has read this message \
                      cannot be confirmed. Review what happened before you send it again.";

enum Run {
    Starting(Sender<Chore>),
    Live(Box<Live>),
    Over,
}

/// The window is declared before the chores' sender, whose loss lets the host end.
struct Live {
    window: Window,
    root: AgentId,
    run_dir: OwnDir,
    picture: Picture,
    chores: Sender<Chore>,
}

enum Host {
    Idle,
    Busy,
    /// A change is to be asked again.
    At(Instant),
}

enum Job {
    /// None may begin.
    Shut,
    Admitted,
    /// Settled at this line, and not yet walked.
    Settled {
        line: u64,
        job: JobId,
        stopped: bool,
    },
}

pub(super) struct Page<P> {
    publish: P,
    run: Run,
    host: Host,
    job: Job,
    ending: Option<End>,
    /// The host has said its last word.
    over: Option<End>,
    /// What waits, in order: during the start all, and later all from a change on.
    held: VecDeque<Ask>,
    /// The queue as last published.
    queue: Vec<String>,
    /// Drawn, and published with the next thing said.
    events: Vec<DesktopEvent>,
    /// The last batch may not have held all the news.
    more: bool,
}

impl<P: FnMut(ConversationUpdate)> Page<P> {
    pub(super) fn new(publish: P, chores: Sender<Chore>) -> Self {
        Self {
            publish,
            run: Run::Starting(chores),
            host: Host::Busy,
            job: Job::Shut,
            ending: None,
            over: None,
            held: VecDeque::new(),
            queue: Vec::new(),
            events: Vec::new(),
            more: false,
        }
    }

    /// Until the host's last word.
    pub(super) fn run(&mut self, heard: &Receiver<Heard>) -> End {
        loop {
            if let Some(end) = self.over {
                return end;
            }
            self.take_in(heard);
            // What was heard decides what is next.
            self.news();
            self.tend();
            self.show_queue();
        }
    }

    /// Wait until something is heard or due, and take in all that lies there.
    fn take_in(&mut self, heard: &Receiver<Heard>) {
        let patience = match self.host {
            _ if self.more => Duration::ZERO,
            Host::At(at) => at.saturating_duration_since(Instant::now()),
            Host::Idle | Host::Busy => Duration::MAX,
        };
        let first = heard.recv_timeout(patience).ok();
        if matches!(self.host, Host::At(at) if at <= Instant::now()) {
            self.host = Host::Idle;
        }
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
        if self.ending.is_some() {
            if let Ask::Say(text) = ask {
                self.back(vec![text], None);
            }
            return;
        }
        // Nothing overtakes what may go already.
        self.forward();
        match ask {
            Ask::Say(text) => self.message(text),
            Ask::Change(request, change) => self.change(request, change),
            Ask::Recall => self.recall(),
            Ask::Stop(job) => self.stop(job),
            Ask::Rewind(turn) => self.rewind(turn),
            Ask::Model(_) => self.held.push_back(ask),
            Ask::End => self.end(End::Wished),
        }
    }

    fn message(&mut self, text: String) {
        let held = (self.held.iter()).any(|held| matches!(held, Ask::Rewind(_)));
        let posted = matches!(&self.run, Run::Live(live) if live.window.rewinding(live.root));
        if held || posted {
            self.back(vec![text], Some(REWINDING));
        } else {
            self.held.push_back(Ask::Say(text));
        }
    }

    fn change(&mut self, request: RequestId, change: FolderChange) {
        let waits = (self.held.iter())
            .any(|held| matches!(held, Ask::Change(other, _) if *other == request));
        if waits {
            let why = format!(
                "Folder request {request} is already waiting, so this one was not queued. \
                 Give each request a number of its own."
            );
            self.back(Vec::new(), Some(&why));
        } else {
            self.held.push_back(Ask::Change(request, change));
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
            self.take_back();
        }
    }

    fn rewind(&mut self, turn: u64) {
        let refused = match &self.run {
            Run::Live(_) if !self.waiting().is_empty() => Some(WAITING),
            Run::Live(live) if !live.window.seen().at_rest(live.root) => Some(WORKING),
            Run::Live(_) => None,
            Run::Starting(_) | Run::Over => Some(STARTING),
        };
        match refused {
            Some(why) => self.back(Vec::new(), Some(why)),
            None => self.held.push_back(Ask::Rewind(turn)),
        }
    }

    /// Give the held words back; the orders stay.
    fn take_back(&mut self) {
        let mut texts = Vec::new();
        self.held.retain_mut(|held| match held {
            Ask::Say(text) => {
                texts.push(mem::take(text));
                false
            }
            _ => true,
        });
        self.back(texts, None);
    }

    fn done(&mut self, done: Done) {
        self.host = Host::Idle;
        match done {
            Done::Begun(begun) => self.begun(*begun),
            Done::Released => {}
            Done::NotYet => self.host = Host::At(Instant::now() + AGAIN),
            // Its account is of a conversation that has failed or been ended.
            Done::Walked(_) if self.ending.is_some() => {}
            Done::Walked(tenures) => self.walked(tenures),
            Done::Changed(request, outcome, tenures) => self.changed(request, outcome, tenures),
            Done::Failed(why) => self.fail(why),
            Done::Over(ended, tenures) => self.over(ended, tenures),
        }
    }

    fn begun(&mut self, begun: Begun) {
        let Run::Starting(chores) = mem::replace(&mut self.run, Run::Over) else {
            return;
        };
        let Begun {
            window,
            root,
            run_dir,
            opening,
            folders,
        } = begun;
        let live = Live {
            window,
            root,
            run_dir,
            picture: Picture::new(root),
            chores,
        };
        // One ended while it started is dropped here, for the host waits for its window.
        if self.ending.is_none() {
            self.run = Run::Live(Box::new(live));
            self.say(ConversationUpdate::Opening { opening });
            self.say(ConversationUpdate::Folders { tenures: folders });
        }
    }

    fn walked(&mut self, tenures: Vec<TenureDto>) {
        self.say(ConversationUpdate::Folders { tenures });
        if let Job::Settled { job, stopped, .. } = mem::replace(&mut self.job, Job::Shut) {
            self.say(ConversationUpdate::JobDone { job, stopped });
        }
    }

    fn changed(&mut self, request: RequestId, outcome: FolderOutcome, tenures: Vec<TenureDto>) {
        // The host withdrew the release to make it.
        self.job = Job::Shut;
        let _made = self.held.pop_front();
        let ends = outcome.ends();
        self.say(ConversationUpdate::Folders { tenures });
        self.say(ConversationUpdate::FolderChanged {
            request: Some(request),
            outcome,
        });
        if ends {
            self.end(End::Failed);
        }
    }

    fn over(&mut self, ended: Result<(), String>, tenures: Vec<TenureDto>) {
        let end = match &ended {
            // With no end asked for, only a stopped start ends so.
            Ok(()) => self.ending.unwrap_or(End::Wished),
            Err(_) => End::Failed,
        };
        (self.ending, self.over) = (Some(end), Some(end));
        self.leave();
        if !tenures.is_empty() {
            self.say(ConversationUpdate::Folders { tenures });
        }
        if let Err(message) = ended {
            self.events.push(DesktopEvent::Failure { message });
        }
        self.flush();
    }

    /// Send what waits ahead of any change.
    fn forward(&mut self) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        while let Some(held) = (self.held).pop_front_if(|held| !matches!(held, Ask::Change(..))) {
            match held {
                Ask::Say(text) => live.window.post(live.root, text),
                Ask::Rewind(turn) => live.window.rewrite(live.root, Rewrite::Rewind(turn)),
                Ask::Model(pick) => live.window.model(live.root, &pick),
                _ => unreachable!("Edit, Stop and End act at once, and a change waits"),
            }
        }
    }

    /// Give the host its next chore, if it has none and there is one.
    fn tend(&mut self) {
        self.forward();
        if self.ending.is_some() || matches!(self.host, Host::Busy) {
            return;
        }
        let Run::Live(live) = &self.run else { return };
        let (window, root) = (&live.window, live.root);
        let chore = match (&self.job, self.held.front()) {
            (Job::Settled { line, .. }, _) => window.certified(*line).then_some(Chore::Walk),
            _ if window.moving(root)
                || window.rewinding(root)
                || window.seen().job(root).is_some() =>
            {
                None
            }
            // Words sent before a change are a job's, which goes first.
            (_, Some(Ask::Change(request, change))) if window.waiting(root).is_empty() => {
                matches!(self.host, Host::Idle).then(|| Chore::Change(*request, change.clone()))
            }
            (Job::Shut, _) => Some(Chore::Release),
            (Job::Admitted, _) => None,
        };
        let Some(chore) = chore else { return };
        if matches!(chore, Chore::Release) {
            self.job = Job::Admitted;
        }
        self.host = Host::Busy;
        // One that is not heard is answered by the host's end.
        let _ = live.chores.send(chore);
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

    /// The news there is, up to a batch, on the page at once.
    fn news(&mut self) {
        let cut = self.more;
        let mut heard = 0;
        while heard < BATCH
            && let Run::Live(live) = &mut self.run
            && let Some(news) = live.window.within(Duration::ZERO)
        {
            self.hear(news);
            heard += 1;
        }
        self.more = heard == BATCH;
        // Only of a drained window: it hides unfinished text whose slice may yet be to draw.
        if (heard > 0 || cut)
            && !self.more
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
                self.events.push(DesktopEvent::Error { message });
            }
            News::Gone(_, why) if !why.is_empty() => self.fail(why.join("\n")),
            News::Gone(..) | News::Certified | News::Present | News::Resumed(..) => {}
            News::Over => {
                if matches!(self.job, Job::Settled { line, .. } if !live.window.certified(line)) {
                    // Said though the run's own failure has ended the conversation.
                    let message = UNREVIEWED.into();
                    self.events.push(DesktopEvent::Failure { message });
                    self.end(End::Failed);
                }
                self.end(End::Unexplained);
                self.leave();
            }
            News::Lost(why) => {
                self.fail(why);
                self.quit_lost();
            }
        }
    }

    fn slice(&mut self, commit: &Commit) {
        let Run::Live(live) = &mut self.run else {
            return;
        };
        let drawn = live.picture.slice(commit);
        let (mut updates, mut failed) = (Vec::new(), None);
        for row in commit.records() {
            match row.value() {
                Record::Forensic(Forensic::TeardownFailed { failure }) => {
                    failed = Some(failure.clone());
                }
                _ if commit.agent() != live.root => {}
                Record::Control(Control::JobOpened) => {
                    let job = exarch::record::JobId::from(commit.number()).into();
                    updates.push(ConversationUpdate::JobBegan { job });
                }
                Record::Control(Control::JobSettled { job, stopped }) => {
                    let (line, job, stopped) = (commit.number(), (*job).into(), *stopped);
                    self.job = Job::Settled { line, job, stopped };
                    live.window.sync(line);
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

    /// The run is over: what still waits is the composer's, and the host may end. What was taken
    /// back and never certified goes last, so that it stands first there.
    fn leave(&mut self) {
        let (waiting, unsure) = self.quit_window();
        self.back(waiting, None);
        let why = (!unsure.is_empty()).then_some(UNSURE);
        self.back(unsure, why);
        self.show_queue();
        self.flush();
    }

    /// The window was not heard out: the agent may have read any of it.
    pub(super) fn quit_lost(&mut self) {
        let (waiting, mut texts) = self.quit_window();
        texts.extend(waiting);
        let why = (!texts.is_empty()).then_some(UNSURE);
        self.back(texts, why);
        self.show_queue();
        self.flush();
    }

    /// Drop the window and the chores' sender: what waited, and what came back uncertified.
    fn quit_window(&mut self) -> (Vec<String>, Vec<String>) {
        let waiting = self.waiting();
        self.held.clear();
        let unsure = match mem::replace(&mut self.run, Run::Over) {
            Run::Live(live) => live.window.into_uncertified(),
            Run::Starting(_) | Run::Over => Vec::new(),
        };
        (waiting, unsure)
    }
}
