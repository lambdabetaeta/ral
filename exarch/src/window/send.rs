//! A window's acts: numbered, sent, and settled by the lines that bear them or
//! by the run's refusal; and the posts whose words come back.

use super::News;
use super::words::{Act, Asking, Up, say};
use crate::record::{
    AgentId, Commit, Control, Post, PostId, Record, Sender, Token, grouped, joined,
};
use std::collections::BTreeMap;
use std::io::Write;

const LOST: &str = "the window has lost the run; nothing was sent";

pub(super) struct Acts {
    window: Token,
    /// The run's life, which a Stop and a recall name.
    pub(super) life: u64,
    last: u64,
    /// `None` once the window has hung up.
    out: Option<Box<dyn Write + Send>>,
    /// Sent and not yet settled.
    unsettled: BTreeMap<u64, (AgentId, Asking)>,
    /// (line, act) of this window's acts that a line not yet certified bears.
    borne: Vec<(u64, u64)>,
    /// The posts pending in the run, and whether this window sent each.
    posts: BTreeMap<(AgentId, PostId), (Post, bool)>,
    /// Words to give back once their line is certified.
    held: Vec<(u64, News)>,
}

impl Acts {
    pub(super) fn new(window: Token, life: u64, out: Box<dyn Write + Send>) -> Self {
        Self {
            window,
            life,
            last: 0,
            out: Some(out),
            unsettled: BTreeMap::new(),
            borne: Vec::new(),
            posts: BTreeMap::new(),
            held: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn unsettled(&self) -> usize {
        self.unsettled.len()
    }

    /// Send `word`; a stream that fails is hung up, and its reader says so.
    pub(super) fn say(&mut self, word: &Up) -> bool {
        let said = self
            .out
            .as_mut()
            .is_some_and(|out| say(out, word).and_then(|()| out.flush()).is_ok());
        if !said {
            self.hang_up();
        }
        said
    }

    pub(super) fn hang_up(&mut self) {
        self.out = None;
    }

    /// Whether a line bears `act`, though it is not yet certified.
    fn is_borne(&self, act: u64) -> bool {
        self.borne.iter().any(|&(_, borne)| borne == act)
    }

    /// Send `deed`, unless the same Stop or recall is still on its way.
    pub(super) fn act(&mut self, agent: AgentId, deed: Asking) -> Option<News> {
        let under_way = self.unsettled.iter().any(|(&act, (of, sent))| {
            *of == agent
                && !self.is_borne(act)
                && match (sent, &deed) {
                    (Asking::Stop { job, .. }, Asking::Stop { job: again, .. }) => job == again,
                    (Asking::Recall { .. }, Asking::Recall { .. }) => true,
                    _ => false,
                }
        });
        if under_way {
            return None;
        }
        self.last += 1;
        let act = self.last;
        let _ = self.unsettled.insert(act, (agent, deed.clone()));
        if self.say(&Up::Act(Act {
            number: act,
            agent,
            deed,
        })) {
            None
        } else {
            self.declined(act, LOST.into())
        }
    }

    pub(super) fn taking_back(&self, agent: AgentId) -> bool {
        self.unsettled.values().any(|(of, sent)| {
            *of == agent && matches!(sent, Asking::Recall { .. } | Asking::Stop { .. })
        })
    }

    /// Whether words of `agent` are on their way: a post not yet seen in its
    /// queue, or what a Stop or recall takes back.
    pub(super) fn moving(&self, agent: AgentId) -> bool {
        let on_its_way = |(&act, (of, sent)): (&u64, &(AgentId, Asking))| {
            *of == agent && matches!(sent, Asking::Post(_)) && !self.is_borne(act)
        };
        self.taking_back(agent) || self.unsettled.iter().any(on_its_way)
    }

    /// A refused post gives its words back; a refused Stop or recall wanted
    /// what is so already.
    pub(super) fn declined(&mut self, act: u64, why: String) -> Option<News> {
        let (agent, deed) = self.unsettled.remove(&act)?;
        let back = match deed {
            Asking::Post(text) => Some(text),
            Asking::Read(_) | Asking::Rewrite(_) | Asking::Model(_) => None,
            Asking::Recall { .. } | Asking::Stop { .. } => return None,
        };
        Some(News::Declined { agent, why, back })
    }

    /// Follow the queue through one slice, and ask that a line which gives words
    /// back be certified.
    pub(super) fn observe(&mut self, commit: &Commit, certified: u64) {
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
        let mine = asked.flatten().is_some();
        self.borne.extend(asked.flatten().map(|act| (line, act)));
        let held = self.held.len();
        for row in rows() {
            match row {
                Control::Posted(post) => {
                    let key = (agent, PostId::of(commit));
                    let _ = self.posts.insert(key, (post.clone(), mine));
                }
                Control::Taken { posts } => {
                    for &id in posts {
                        let _ = self.posts.remove(&(agent, id));
                    }
                }
                Control::SessionResumed { imported, .. } => {
                    for &id in imported {
                        let _ = self.posts.remove(&(agent, id));
                    }
                }
                Control::Withdrawn { posts } => {
                    // By a window's act the words go to that window; else they
                    // are lost, and go to whoever sent them.
                    let lost = match asked {
                        Some(_) => mine.then_some(false),
                        None => Some(true),
                    };
                    let gone = |id| posts.iter().any(|&post| post == id);
                    self.leave(agent, line, gone, lost);
                }
                Control::SessionClosed => self.leave(agent, line, |_| true, Some(true)),
                _ => {}
            }
        }
        if self.held.len() > held && line > certified {
            let _ = self.say(&Up::Sync(line));
        }
    }

    /// The posts `gone` names leave `agent`'s queue at `line`. With `lost`,
    /// words come back: all of them, or if lost those this window sent.
    fn leave(
        &mut self,
        agent: AgentId,
        line: u64,
        gone: impl Fn(PostId) -> bool,
        lost: Option<bool>,
    ) {
        if let Some(lost) = lost {
            let pending = self
                .posts
                .iter()
                .filter(|((of, _), _)| *of == agent)
                .map(|(&(_, id), (post, _))| (id, post));
            let texts: Vec<_> = grouped(pending)
                .filter(|run| matches!(run.first.1.sender, Sender::Human { .. }))
                .filter_map(|run| {
                    let mut back = run
                        .iter()
                        .filter(|&&(id, _)| gone(id) && (!lost || self.posts[&(agent, id)].1))
                        .map(|&(_, post)| post)
                        .peekable();
                    back.peek().is_some().then(|| joined(back))
                })
                .collect();
            if !texts.is_empty() {
                let news = News::Back { agent, texts, lost };
                self.held.push((line, news));
            }
        }
        self.posts.retain(|&(of, id), _| of != agent || !gone(id));
    }

    /// The log is certified through `line`: what that settles, and what comes back.
    pub(super) fn certified(&mut self, line: u64) -> impl Iterator<Item = News> {
        let settled = self.borne.extract_if(.., |(at, _)| *at <= line);
        if let Some(act) = settled.map(|(_, act)| act).max() {
            self.unsettled.retain(|&sent, _| sent > act);
        }
        self.held
            .extract_if(.., move |(at, _)| *at <= line)
            .map(|(_, news)| news)
    }
}
