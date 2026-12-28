//! A window's actions: numbered, sent, and settled by the lines that bear them or
//! by the run's refusal; and the words that come back.

use super::WindowEvent;
use super::messages::{NumberedAction, Rejoin, SentAction, ToRun, send};
use crate::agent_directory::ContextRewrite;
use crate::record::{
    AgentId, Commit, Control, Cursor, Ledger, NonEmpty, PostId, Record, Sender, Token, grouped,
    joined,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

pub(super) const LOST: &str = "the window has lost the exarchate; nothing was sent";

pub(super) struct ActionSender {
    window: Token,
    last: u64,
    /// `None` before there is a run, and once the window has hung up.
    out: Option<Box<dyn Write + Send>>,
    /// Sent and not yet settled.
    unsettled: BTreeMap<u64, (AgentId, SentAction)>,
    /// Line and action numbers waiting for certification.
    borne: Vec<(u64, u64)>,
    /// The posts this window sent.
    posted: BTreeSet<(AgentId, PostId)>,
    held: Vec<ReturnedPrompts>,
}

/// Words to give back once their `line` is certified; `lost` if nobody asked for them.
struct ReturnedPrompts {
    line: u64,
    agent: AgentId,
    texts: Vec<String>,
    lost: bool,
}

impl ActionSender {
    pub(super) fn new(window: Token, out: Option<Box<dyn Write + Send>>) -> Self {
        Self {
            window,
            last: 0,
            out,
            unsettled: BTreeMap::new(),
            borne: Vec::new(),
            posted: BTreeSet::new(),
            held: Vec::new(),
        }
    }

    /// Send `word`; a stream that fails is hung up, and its reader says so.
    pub(super) fn send(&mut self, word: &ToRun) -> bool {
        let sent = |out: &mut Box<dyn Write + Send>| send(out, word).and_then(|()| out.flush());
        drop(self.out.take_if(|out| sent(out).is_err()));
        self.out.is_some()
    }

    pub(super) fn hang_up(&mut self) {
        self.out = None;
    }

    /// Send `action`, or return its number if the stream has failed.
    pub(super) fn act(&mut self, agent: AgentId, action: SentAction) -> Result<(), u64> {
        self.last += 1;
        let number = self.last;
        let _ = self.unsettled.insert(number, (agent, action.clone()));
        let action = ToRun::NumberedAction(NumberedAction {
            number,
            agent,
            action,
        });
        if self.send(&action) {
            Ok(())
        } else {
            Err(number)
        }
    }

    /// What it says of itself when it comes back, having hung up. The run then takes nothing
    /// more of what was sent until now.
    pub(super) fn rejoin(&self, read_to: Cursor, troubles: usize) -> (Token, Rejoin) {
        let rejoin = Rejoin {
            sent: self.last,
            read_to,
            troubles,
        };
        (self.window.clone(), rejoin)
    }

    /// Speak on `out`, all being read that the log held when the run greeted this window again:
    /// what no line of it bears was not taken, and is given back or named.
    pub(super) fn resume(&mut self, out: Box<dyn Write + Send>) -> Vec<WindowEvent> {
        self.out = Some(out);
        let borne: BTreeSet<u64> = self.borne.iter().map(|&(_, number)| number).collect();
        let untaken = (self.unsettled).extract_if(.., |number, _| !borne.contains(number));
        // The latest first, since each is put before what is in the box.
        let mut untaken: Vec<_> = untaken
            .map(|(_, (agent, action))| {
                let (what, back) = match action {
                    SentAction::Post(text) => {
                        ("your message, which is in the box".into(), Some(text))
                    }
                    other => (format!("this: {other}"), None),
                };
                let why = format!("the link was cut, and the exarchate's log does not have {what}");
                WindowEvent::Declined { agent, why, back }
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
        let sent = self
            .unsettled
            .values()
            .map(|(_, action)| action.to_string());
        let back = self.held.iter().flat_map(|held| held.texts.clone());
        sent.chain(back).collect()
    }

    /// Whether a Stop or a recall of `agent` is unsettled.
    pub(super) fn taking_back(&self, agent: AgentId) -> bool {
        (self.unsettled.values()).any(|(of, sent)| {
            *of == agent && matches!(sent, SentAction::Recall | SentAction::Stop(_))
        })
    }

    /// Whether words of `agent` are on their way: a post not yet seen in its
    /// queue, or what a Stop or recall takes back.
    pub(super) fn moving(&self, agent: AgentId) -> bool {
        self.taking_back(agent) || self.on_their_way(agent).next().is_some()
    }

    /// Iterate over sent actions for `agent` not yet seen in the log, in order.
    fn unborne(&self, agent: AgentId) -> impl Iterator<Item = &SentAction> {
        let borne = |number| self.borne.iter().any(|&(_, borne)| borne == number);
        (self.unsettled.iter())
            .filter(move |&(&number, &(of, _))| of == agent && !borne(number))
            .map(|(_, (_, action))| action)
    }

    /// The posts for `agent` that no line seen bears yet, in order.
    pub(super) fn on_their_way(&self, agent: AgentId) -> impl Iterator<Item = &str> {
        self.unborne(agent).filter_map(|action| match action {
            SentAction::Post(text) => Some(text.as_str()),
            _ => None,
        })
    }

    /// Whether a rewind of `agent` is on its way.
    pub(super) fn rewinding(&self, agent: AgentId) -> bool {
        (self.unborne(agent)).any(|action| {
            matches!(
                action,
                SentAction::ContextRewrite(ContextRewrite::Rewind(_))
            )
        })
    }

    /// A refused post gives its words back; a refused Stop or recall wanted
    /// what is so already.
    pub(super) fn declined(&mut self, number: u64, why: String) -> Option<WindowEvent> {
        let (agent, action) = self.unsettled.remove(&number)?;
        let back = match action {
            SentAction::Post(text) => Some(text),
            SentAction::ContextRead(_)
            | SentAction::ContextRewrite(_)
            | SentAction::Model(_)
            | SentAction::Folder(_) => None,
            SentAction::Recall | SentAction::Stop(_) => return None,
        };
        Some(WindowEvent::Declined { agent, why, back })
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
        self.borne
            .extend(asked.flatten().map(|number| (line, number)));
        let (mut withdrawn, mut closed) = (Vec::new(), false);
        for row in rows() {
            match row {
                Control::Posted(_) if asked.flatten().is_some() => {
                    let _ = self.posted.insert((agent, PostId::of(commit)));
                }
                Control::Withdrawn { posts } => withdrawn.extend(posts),
                Control::SessionClosed => closed = true,
                _ => {}
            }
        }
        // A window action returns words to that window; otherwise they go back
        // to whoever sent them, marked as lost.
        if asked == Some(None) || !closed && withdrawn.is_empty() {
            return;
        }
        let lost = asked.is_none();
        let back = |id| (closed || withdrawn.contains(&id)) && (!lost || self.posted(agent, id));
        let pending = (before.control(agent).into_iter()).flat_map(|of| of.mail().pending());
        let texts: Vec<_> = grouped(pending)
            .filter(|run| matches!(run.first.1.sender, Sender::Human))
            .filter_map(|run| {
                let back = run.iter().filter(|&&(id, _)| back(id));
                NonEmpty::collect(back.map(|&(_, post)| post))
            })
            .map(|run| joined(run.into_iter()))
            .collect();
        if !texts.is_empty() {
            self.held.push(ReturnedPrompts {
                line,
                agent,
                texts,
                lost,
            });
            let _ = self.send(&ToRun::Sync(line));
        }
    }

    /// The log is certified through `line`: what that settles, and what comes back.
    pub(super) fn certified(&mut self, line: u64) -> impl Iterator<Item = WindowEvent> {
        let settled = self.borne.extract_if(.., |(at, _)| *at <= line);
        if let Some(number) = settled.map(|(_, number)| number).max() {
            self.unsettled.retain(|&sent, _| sent > number);
        }
        self.held
            .extract_if(.., move |held| held.line <= line)
            .map(|held| WindowEvent::Back {
                agent: held.agent,
                texts: held.texts,
                lost: held.lost,
            })
    }

    /// The words whose line is not certified, which [`Self::certified`] will not give.
    pub(super) fn uncertified(&mut self) -> Vec<String> {
        (self.held.drain(..)).flat_map(|held| held.texts).collect()
    }
}
