//! A window's acts: numbered, sent, and settled by the lines that bear them or
//! by the run's refusal; and the words that come back.

use super::News;
use super::words::{Act, Asking, Up, say};
use crate::port::Rewrite;
use crate::record::{
    AgentId, Commit, Control, Ledger, NonEmpty, PostId, Record, Sender, Token, grouped, joined,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const LOST: &str = "the window has lost the run; nothing was sent";

pub(super) struct Acts {
    window: Token,
    last: u64,
    /// `None` before there is a run, and once the window has hung up.
    out: Option<Box<dyn Write + Send>>,
    /// Sent and not yet settled.
    unsettled: BTreeMap<u64, (AgentId, Asking)>,
    /// (line, act) of this window's acts that a line not yet certified bears.
    borne: Vec<(u64, u64)>,
    /// The posts this window sent.
    posted: BTreeSet<(AgentId, PostId)>,
    held: Vec<Held>,
}

/// Words to give back once their `line` is certified; `lost` if nobody asked for them.
struct Held {
    line: u64,
    agent: AgentId,
    texts: Vec<String>,
    lost: bool,
}

impl Acts {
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
    pub(super) fn say(&mut self, word: &Up) -> bool {
        let sent = |out: &mut Box<dyn Write + Send>| say(out, word).and_then(|()| out.flush());
        drop(self.out.take_if(|out| sent(out).is_err()));
        self.out.is_some()
    }

    pub(super) fn hang_up(&mut self) {
        self.out = None;
    }

    pub(super) fn act(&mut self, agent: AgentId, deed: Asking) -> Option<News> {
        self.last += 1;
        let number = self.last;
        let _ = self.unsettled.insert(number, (agent, deed.clone()));
        let act = Up::Act(Act {
            number,
            agent,
            deed,
        });
        if self.say(&act) {
            None
        } else {
            self.declined(number, LOST.into())
        }
    }

    /// Whether `commit` takes up a post that this window sent.
    pub(super) fn asked(&self, commit: &Commit) -> bool {
        let ours = |&post: &PostId| self.posted.contains(&(commit.agent(), post));
        (commit.records().iter()).any(|row| {
            matches!(row.value(), Record::Control(Control::Taken { posts })
                if posts.iter().any(ours))
        })
    }

    pub(super) fn unsettled(&self) -> Vec<String> {
        let sent = self.unsettled.values().map(|(_, deed)| deed.to_string());
        let back = self.held.iter().flat_map(|held| held.texts.clone());
        sent.chain(back).collect()
    }

    /// Whether a Stop or a recall of `agent` is unsettled.
    pub(super) fn taking_back(&self, agent: AgentId) -> bool {
        (self.unsettled.values())
            .any(|(of, sent)| *of == agent && matches!(sent, Asking::Recall | Asking::Stop(_)))
    }

    /// Whether words of `agent` are on their way: a post not yet seen in its
    /// queue, or what a Stop or recall takes back.
    pub(super) fn moving(&self, agent: AgentId) -> bool {
        self.taking_back(agent) || self.on_their_way(agent).next().is_some()
    }

    /// What `agent` was asked that no line seen bears yet, in order.
    fn unborne(&self, agent: AgentId) -> impl Iterator<Item = &Asking> {
        let borne = |act| self.borne.iter().any(|&(_, borne)| borne == act);
        (self.unsettled.iter())
            .filter(move |&(&act, &(of, _))| of == agent && !borne(act))
            .map(|(_, (_, deed))| deed)
    }

    /// The posts for `agent` that no line seen bears yet, in order.
    pub(super) fn on_their_way(&self, agent: AgentId) -> impl Iterator<Item = &str> {
        self.unborne(agent).filter_map(|deed| match deed {
            Asking::Post(text) => Some(text.as_str()),
            _ => None,
        })
    }

    /// Whether a rewind of `agent` is on its way.
    pub(super) fn rewinding(&self, agent: AgentId) -> bool {
        (self.unborne(agent)).any(|deed| matches!(deed, Asking::Rewrite(Rewrite::Rewind(_))))
    }

    /// A refused post gives its words back; a refused Stop or recall wanted
    /// what is so already.
    pub(super) fn declined(&mut self, act: u64, why: String) -> Option<News> {
        let (agent, deed) = self.unsettled.remove(&act)?;
        let back = match deed {
            Asking::Post(text) => Some(text),
            Asking::Read(_) | Asking::Rewrite(_) | Asking::Model(_) | Asking::Folder(_) => None,
            Asking::Recall | Asking::Stop(_) => return None,
        };
        Some(News::Declined { agent, why, back })
    }

    /// Note what one slice does to this window's acts and posts, given the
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
            Control::Asked { window, act } => Some((*window == self.window).then_some(*act)),
            _ => None,
        });
        self.borne.extend(asked.flatten().map(|act| (line, act)));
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
        // By a window's act the words go to that window; else they are lost, and
        // go to whoever sent them.
        if asked == Some(None) || !closed && withdrawn.is_empty() {
            return;
        }
        let lost = asked.is_none();
        let back = |id| {
            (closed || withdrawn.contains(&id)) && (!lost || self.posted.contains(&(agent, id)))
        };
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
            self.held.push(Held {
                line,
                agent,
                texts,
                lost,
            });
            let _ = self.say(&Up::Sync(line));
        }
    }

    /// The log is certified through `line`: what that settles, and what comes back.
    pub(super) fn certified(&mut self, line: u64) -> impl Iterator<Item = News> {
        let settled = self.borne.extract_if(.., |(at, _)| *at <= line);
        if let Some(act) = settled.map(|(_, act)| act).max() {
            self.unsettled.retain(|&sent, _| sent > act);
        }
        self.held
            .extract_if(.., move |held| held.line <= line)
            .map(|held| News::Back {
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
