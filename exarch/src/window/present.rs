//! The present of each agent, which no line of the log says: a state and not a
//! history, so that a window that fell behind is told what is, and no more.

use super::words::{Grown, Present, Vitals};
use crate::record::{AgentId, AgentState, Transient};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Presents {
    /// Counts the changes.
    rev: u64,
    agents: BTreeMap<AgentId, Live>,
}

/// What of the present one window has been told.
#[derive(Default)]
pub(super) struct Told {
    rev: u64,
    /// Each agent's `rev`, and its two lanes as [`Lane::grown`] leaves them.
    agents: BTreeMap<AgentId, (u64, [(u64, usize); 2])>,
}

struct Live {
    rev: u64,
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

/// An unfinished line, and how often it has been cut.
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

    /// The text past the last newline is what no line of the log holds yet.
    fn carry(&mut self, delta: &str) {
        match delta.rfind('\n') {
            Some(newline) => {
                self.text.clear();
                self.text.push_str(&delta[newline + 1..]);
                self.cuts += 1;
            }
            None => self.text.push_str(delta),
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
        self.rev += 1;
        let live = self.agents.entry(agent).or_insert_with(|| Live {
            rev: 0,
            answer: Lane::default(),
            thought: Lane::default(),
            vitals: Vitals {
                state: AgentState::Ready,
                since: now,
                streamed: 0,
                silent: None,
                fault: None,
                gone: false,
            },
        });
        live.rev = self.rev;
        live
    }

    /// Take in one live event: every kind of them, so that a new one does not
    /// compile until it is said what it is in the present.
    pub(super) fn hear(&mut self, agent: AgentId, transient: Transient, now: u64) {
        match transient {
            Transient::Token(text) => {
                let live = self.touch(agent, now);
                live.thought.clear();
                live.answer.carry(&text);
                live.vitals.streamed += text.chars().count() as u64;
            }
            Transient::Thinking(text) => {
                let live = self.touch(agent, now);
                live.thought.carry(&text);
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
            Transient::Died { .. } => {
                let live = self.touch(agent, now);
                live.cut();
                live.vitals.gone = true;
            }
            Transient::Fault { text } => self.touch(agent, now).vitals.fault = Some(text),
            Transient::StopReason(_) | Transient::ExchangeEnded | Transient::Elided { .. } => {}
        }
    }

    /// `agent` is there.
    pub(super) fn born(&mut self, agent: AgentId, now: u64) {
        let _ = self.touch(agent, now);
    }

    pub(super) fn gone(&self, agent: AgentId) -> bool {
        self.agents.get(&agent).is_some_and(|live| live.vitals.gone)
    }

    /// What has changed since a window was `told`, which is told it now.
    pub(super) fn news(&self, told: &mut Told) -> Vec<Present> {
        told.rev = self.rev;
        let mut news = Vec::new();
        for (&agent, live) in &self.agents {
            let (rev, [answer, thought]) = told.agents.entry(agent).or_default();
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

    pub(super) fn has_news(&self, told: &Told) -> bool {
        self.rev != told.rev
    }

    /// The bytes of unfinished lines held.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.agents
            .values()
            .map(|live| live.answer.text.len() + live.thought.text.len())
            .sum()
    }
}
