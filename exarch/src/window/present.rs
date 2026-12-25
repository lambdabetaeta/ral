//! The present of each agent, which no line of the log says: a state and not a
//! history, so that a window that fell behind is told what is, and no more.

use super::words::{Grown, Present, Vitals};
use crate::record::{AgentId, AgentState, Cause, Commit, Display, Record, Transient};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Presents(BTreeMap<AgentId, Live>);

/// What of the present one window has been told: of each agent its `rev`, and its
/// two lanes as [`Lane::grown`] leaves them.
#[derive(Default)]
pub(super) struct Told(BTreeMap<AgentId, (u64, [(u64, usize); 2])>);

struct Live {
    /// Counts the changes.
    rev: u64,
    root: bool,
    answer: Lane,
    thought: Lane,
    vitals: Vitals,
}

impl Live {
    fn cut(&mut self) {
        self.answer.clear();
        self.thought.clear();
    }
}

/// What of a stream is in no line of the log, and how often it has been cut.
#[derive(Default)]
struct Lane {
    text: String,
    cuts: u64,
}

impl Lane {
    fn clear(&mut self) {
        if !self.text.is_empty() {
            self.text.clear();
            self.cuts += 1;
        }
    }

    /// The log has `line`.
    fn record(&mut self, line: &str) {
        if !self.text.is_empty() {
            // A lane that does not begin so has lost text, and goes whole.
            let had = self.text.starts_with(line).then_some(line.len());
            drop(self.text.drain(..had.unwrap_or(self.text.len())));
            self.cuts += 1;
        }
    }

    /// What makes a window's copy, `told` as (cuts, length), this one.
    fn grown(&self, told: &mut (u64, usize)) -> Grown {
        let keep = if told.0 == self.cuts { told.1 } else { 0 };
        *told = (self.cuts, self.text.len());
        Grown {
            keep,
            add: self.text[keep..].into(),
        }
    }
}

impl Presents {
    /// `agent`'s present, to change it.
    fn touch(&mut self, agent: AgentId, now: u64) -> &mut Live {
        let live = self.0.entry(agent).or_insert_with(|| Live {
            rev: 0,
            root: false,
            answer: Lane::default(),
            thought: Lane::default(),
            vitals: Vitals {
                state: AgentState::Ready,
                since: now,
                streamed: 0,
                silent: None,
                fault: None,
                gone: None,
            },
        });
        live.rev += 1;
        live
    }

    /// Take in one live event: every kind of them, so that a new one does not
    /// compile until it is said what it is in the present.
    pub(super) fn hear(&mut self, agent: AgentId, transient: Transient, now: u64) {
        match transient {
            Transient::Token(text) => {
                let live = self.touch(agent, now);
                live.answer.text.push_str(&text);
                live.vitals.streamed += text.chars().count() as u64;
            }
            Transient::Thinking(text) => {
                let live = self.touch(agent, now);
                live.thought.text.push_str(&text);
                live.vitals.streamed += text.chars().count() as u64;
            }
            Transient::State(next) => {
                let vitals = &mut self.touch(agent, now).vitals;
                if vitals.state != next {
                    (vitals.state, vitals.since, vitals.streamed) = (next, now, 0);
                }
            }
            Transient::ShellSilent(silent) => {
                self.touch(agent, now).vitals.silent = silent.then_some(now);
            }
            Transient::Boundary => self.touch(agent, now).cut(),
            Transient::Died {
                reason,
                mut failures,
            } => {
                let live = self.touch(agent, now);
                live.cut();
                // A root's death is a failure by its reason alone; a helper's is
                // its parent's affair.
                if live.root
                    && failures.is_empty()
                    && !matches!(reason, Cause::Ended | Cause::Cancelled)
                {
                    failures.push(reason.explain());
                }
                live.vitals.gone = Some(failures);
            }
            Transient::Fault { text } => self.touch(agent, now).vitals.fault = Some(text),
            Transient::StopReason(_) | Transient::ExchangeEnded | Transient::Elided { .. } => {}
        }
    }

    /// The log has `commit`: its prose is unfinished no more.
    pub(super) fn record(&mut self, commit: &Commit) {
        let Some(live) = self.0.get_mut(&commit.agent()) else {
            return;
        };
        for row in commit.records() {
            let (lane, line) = match row.value() {
                Record::Display(Display::Answer { text }) => (&mut live.answer, text),
                Record::Display(Display::Thinking { text }) => (&mut live.thought, text),
                _ => continue,
            };
            lane.record(line);
            live.rev += 1;
        }
    }

    /// `agent` is there.
    pub(super) fn born(&mut self, agent: AgentId, root: bool, now: u64) {
        self.touch(agent, now).root = root;
    }

    /// The first root at work, or else the first: what it is doing, and since when.
    pub(super) fn foremost(&self) -> Option<(AgentId, AgentState, u64)> {
        let live = (self.0.iter()).filter(|(_, live)| live.root && live.vitals.gone.is_none());
        live.min_by_key(|(_, live)| !live.vitals.state.pending())
            .map(|(&agent, live)| (agent, live.vitals.state, live.vitals.since))
    }

    /// Whether there were roots, and all have gone.
    pub(super) fn over(&self) -> bool {
        let mut roots = self.0.values().filter(|live| live.root).peekable();
        roots.peek().is_some() && roots.all(|live| live.vitals.gone.is_some())
    }

    /// Who has gone, and nothing unfinished: all that a window may be told
    /// before it has the history, a line of which might else hide it.
    pub(super) fn gone(&self) -> Vec<Present> {
        (self.0.iter())
            .filter(|(_, live)| live.vitals.gone.is_some())
            .map(|(&agent, live)| Present {
                agent,
                answer: Grown::default(),
                thought: Grown::default(),
                vitals: live.vitals.clone(),
            })
            .collect()
    }

    /// What has changed since a window was `told`, which is told it now.
    pub(super) fn news(&self, told: &mut Told) -> Vec<Present> {
        let mut news = Vec::new();
        for (&agent, live) in &self.0 {
            let (rev, [answer, thought]) = told.0.entry(agent).or_default();
            if *rev != live.rev {
                *rev = live.rev;
                news.push(Present {
                    agent,
                    answer: live.answer.grown(answer),
                    thought: live.thought.grown(thought),
                    vitals: live.vitals.clone(),
                });
            }
        }
        news
    }

    /// The bytes of unfinished lines held.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.0
            .values()
            .map(|live| live.answer.text.len() + live.thought.text.len())
            .sum()
    }
}
