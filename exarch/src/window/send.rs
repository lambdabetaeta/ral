//! A window's actions: numbered, sent, and settled by the lines that bear them or
//! by the exarchate's refusal; and the words that come back.

use super::WindowEvent;
use super::messages::{FromWindow, NumberedAction, Rejoin, send};
use crate::agent_directory::UserAction;
use crate::record::{
    AgentCommand, AgentId, Commit, Control, ControlState, Ledger, PostId, Record, Sender, Token,
    UserMessage, said,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const LOST: &str = "the window has lost the exarchate; nothing was sent";

pub(super) struct ActionSender {
    window: Token,
    last: u64,
    /// `None` before there is an exarchate, and once the window has hung up.
    out: Option<Box<dyn Write + Send>>,
    /// By their numbers.
    unsettled: BTreeMap<u64, Unsettled>,
    /// The posts this window sent.
    posted: BTreeSet<(AgentId, PostId)>,
    /// What to say of a line, once it is certified.
    held: Vec<(u64, WindowEvent)>,
}

/// An action that was sent, until it is refused or the line that bears it is certified.
struct Unsettled {
    agent: AgentId,
    action: UserAction,
    /// The line that bears it, once that is read.
    line: Option<u64>,
}

/// The messages that `event` gives back.
fn words(event: &WindowEvent) -> &[UserMessage] {
    match event {
        WindowEvent::Back { messages, .. } => messages,
        _ => &[],
    }
}

/// Whether `action` may give queued words back.
pub(super) fn takes_back(action: &UserAction) -> bool {
    matches!(
        action,
        UserAction::Recall | UserAction::Stop(_) | UserAction::Dismiss
    )
}

/// `action` was not taken: words go back.
pub(super) fn refused(agent: AgentId, action: UserAction, why: String) -> WindowEvent {
    let back = match action {
        UserAction::Post(message) => Some(message),
        _ => None,
    };
    WindowEvent::Declined { agent, why, back }
}

impl ActionSender {
    pub(super) fn new(window: Token, out: Option<Box<dyn Write + Send>>) -> Self {
        Self {
            window,
            last: 0,
            out,
            unsettled: BTreeMap::new(),
            posted: BTreeSet::new(),
            held: Vec::new(),
        }
    }

    /// Send `word`; a stream that fails is hung up, and its reader says so.
    pub(super) fn send(&mut self, word: &FromWindow) -> bool {
        let sent = |out: &mut Box<dyn Write + Send>| send(out, word).and_then(|()| out.flush());
        drop(self.out.take_if(|out| sent(out).is_err()));
        self.out.is_some()
    }

    pub(super) fn hang_up(&mut self) {
        self.out = None;
    }

    /// Send `action`. If the stream fails, it is refused, unless the window `heals`: then the log
    /// says whether it was taken.
    pub(super) fn act(
        &mut self,
        agent: AgentId,
        action: UserAction,
        heals: bool,
    ) -> Option<WindowEvent> {
        self.last += 1;
        let number = self.last;
        let sent = Unsettled {
            agent,
            action: action.clone(),
            line: None,
        };
        let _ = self.unsettled.insert(number, sent);
        let action = FromWindow::NumberedAction(NumberedAction {
            number,
            agent,
            action,
        });
        if self.send(&action) || heals {
            None
        } else {
            self.declined(number, LOST.into())
        }
    }

    /// What it says of itself when it comes back, having hung up. The exarchate then takes nothing
    /// more of what was sent until now.
    pub(super) fn rejoin(&self, read_to: u64, troubles: usize) -> (Token, Rejoin) {
        let rejoin = Rejoin {
            sent: self.last,
            read_to,
            troubles,
        };
        (self.window.clone(), rejoin)
    }

    pub(super) fn speak_on(&mut self, out: Box<dyn Write + Send>) {
        self.out = Some(out);
    }

    /// All being read that the log held when the exarchate greeted this window again: what no line
    /// of it bears was not taken, and is given back or named.
    pub(super) fn untaken(&mut self) -> Vec<WindowEvent> {
        let untaken = (self.unsettled).extract_if(.., |_, sent| sent.line.is_none());
        // The latest first, since each is put before what is in the box.
        let mut untaken: Vec<_> = untaken
            .map(|(_, Unsettled { agent, action, .. })| {
                let what = match &action {
                    UserAction::Post(_) => "your message".into(),
                    other => format!("this: {other}"),
                };
                let why = format!("the link was cut, and the exarchate's log does not have {what}");
                refused(agent, action, why)
            })
            .collect();
        untaken.reverse();
        untaken
    }

    /// Whether this window sent `post` to `agent`.
    pub(super) fn posted(&self, agent: AgentId, post: PostId) -> bool {
        self.posted.contains(&(agent, post))
    }

    /// Whether `commit` takes up a post that this window sent.
    pub(super) fn asked(&self, commit: &Commit) -> bool {
        let ours = |&post: &PostId| self.posted(commit.agent(), post);
        (commit.records().iter()).any(|row| {
            matches!(row.value(), Record::Control(Control::Taken { posts })
                if posts.iter().any(ours))
        })
    }

    pub(super) fn unsettled(&self) -> Vec<String> {
        let sent = self.unsettled.values().map(|sent| sent.action.to_string());
        let back = (self.held.iter()).flat_map(|(_, event)| words(event));
        sent.chain(back.map(ToString::to_string)).collect()
    }

    /// Whether a Stop, a recall or a dismissal of `agent` is unsettled.
    pub(super) fn taking_back(&self, agent: AgentId) -> bool {
        (self.unsettled.values()).any(|sent| sent.agent == agent && takes_back(&sent.action))
    }

    /// Whether words of `agent` are on their way: a post not yet seen in its
    /// queue, or what a Stop, recall or dismissal takes back.
    pub(super) fn moving(&self, agent: AgentId) -> bool {
        self.taking_back(agent) || self.on_their_way(agent).next().is_some()
    }

    /// Iterate over sent actions for `agent` not yet seen in the log, in order.
    pub(super) fn unborne(&self, agent: AgentId) -> impl Iterator<Item = &UserAction> {
        (self.unsettled.values())
            .filter(move |sent| sent.agent == agent && sent.line.is_none())
            .map(|sent| &sent.action)
    }

    /// The posts for `agent` that no line seen bears yet, in order.
    pub(super) fn on_their_way(&self, agent: AgentId) -> impl Iterator<Item = &UserMessage> {
        self.unborne(agent).filter_map(|action| match action {
            UserAction::Post(message) => Some(message),
            _ => None,
        })
    }

    /// Whether a rewind of `agent` is on its way.
    pub(super) fn rewinding(&self, agent: AgentId) -> bool {
        (self.unborne(agent))
            .any(|action| matches!(action, UserAction::Command(AgentCommand::Rewind(_))))
    }

    /// A refused post gives its words back; a refused Stop or recall wanted
    /// what is so already.
    pub(super) fn declined(&mut self, number: u64, why: String) -> Option<WindowEvent> {
        let Unsettled { agent, action, .. } = self.unsettled.remove(&number)?;
        let moot = matches!(action, UserAction::Recall | UserAction::Stop(_));
        (!moot).then(|| refused(agent, action, why))
    }

    /// Note what one slice does to this window's actions and posts, given the
    /// ledger as it was `before` its line.
    pub(super) fn observe(&mut self, before: &Ledger, commit: &Commit) {
        let (agent, line) = (commit.agent(), commit.number());
        let rows = || {
            commit.records().iter().filter_map(|row| match row.value() {
                Record::Control(control) => Some(control),
                Record::Transcript(_) | Record::Display(_) | Record::Forensic(_) => None,
            })
        };
        // `Some(None)`: another window asked for this line.
        let asked = rows().find_map(|row| match row {
            Control::Asked { window, action } => Some((*window == self.window).then_some(*action)),
            _ => None,
        });
        if let Some(number) = asked.flatten()
            && let Some(sent) = self.unsettled.get_mut(&number)
        {
            sent.line = Some(line);
        }
        // How the agent came to lose all that was asked of it.
        let (mut withdrawn, mut lost_all) = (Vec::new(), None);
        for row in rows() {
            match row {
                Control::Posted(_) if asked.flatten().is_some() => {
                    let _ = self.posted.insert((agent, PostId::of(commit)));
                }
                Control::Withdrawn { posts } => withdrawn.extend(posts),
                Control::SessionClosed => lost_all = Some("has ended"),
                Control::Dismissed => lost_all = Some("was dismissed"),
                _ => {}
            }
        }
        // A window action returns words to that window; otherwise they go back
        // to whoever sent them, marked as lost.
        if asked == Some(None) || lost_all.is_none() && withdrawn.is_empty() {
            return;
        }
        let lost = asked.is_none();
        let back = |id| {
            (lost_all.is_some() || withdrawn.contains(&id)) && (!lost || self.posted(agent, id))
        };
        let pending = || (before.control(agent).into_iter()).flat_map(|of| of.mail().pending());
        let messages: Vec<_> = said(pending(), back).collect();
        let name = before.control(agent).map_or("?", ControlState::name);
        // Nothing else says that a queued `/new` or `/branch` went with a close or a dismissal.
        let unrun = pending().filter_map(|(id, post)| {
            let went = lost_all?;
            let instead = match post.sender {
                Sender::Command(AgentCommand::New { .. }) => ": type it in another tab",
                // Another agent has another conversation.
                Sender::Command(AgentCommand::Branch { .. }) => "",
                _ => return None,
            };
            back(id).then(|| WindowEvent::Declined {
                agent,
                why: format!("`{}` did not run, as `{name}` {went}{instead}", post.text),
                back: None,
            })
        });
        // Words first: they are unsettled until their event is taken.
        let words = (!messages.is_empty()).then_some(WindowEvent::Back {
            agent,
            messages,
            lost,
        });
        let told: Vec<_> = words.into_iter().chain(unrun).collect();
        if !told.is_empty() {
            (self.held).extend(told.into_iter().map(|event| (line, event)));
            let _ = self.send(&FromWindow::Sync(line));
        }
    }

    /// The log is certified through `line`: what that settles, and what comes back.
    pub(super) fn certified(&mut self, line: u64) -> impl Iterator<Item = WindowEvent> {
        (self.unsettled).retain(|_, sent| sent.line.is_none_or(|at| at > line));
        self.held
            .extract_if(.., move |(at, _)| *at <= line)
            .map(|(_, event)| event)
    }

    /// The words whose line is not certified, which [`Self::certified`] will not give.
    pub(super) fn uncertified(&mut self) -> Vec<UserMessage> {
        (self.held.drain(..))
            .flat_map(|(_, event)| words(&event).to_vec())
            .collect()
    }
}
