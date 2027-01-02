//! Posting on the board: the post is durable first, then its line, before any other post is made.
//! The board's lock comes before the exarchate's, so no holder of a [`Guard`] may touch the board.

use super::super::Guard;
use super::Actor;
use crate::app::now_unix_ms;
use crate::crash::Point;
use crate::failure::{BoardFailure, ExarchFailure};
use crate::record::posting::{Posting, Said, tags};
use crate::record::{
    AgentId, Audience, EnquiryAction, Line, PostId, PostingId, SideRow, Unavailable, ViewEvent,
};
use std::collections::{BTreeMap, BTreeSet};

impl Guard<'_> {
    /// Whether a post of `author`'s may tag `agent`.
    pub(in crate::exarchate) fn may_tag(&self, author: AgentId, agent: AgentId) -> bool {
        (self.live_agent(agent)).is_ok_and(|live| live.attached && !live.who.listens())
            && self.log.pre(now_unix_ms()).may_wake(author, agent)
    }

    /// The agents that a post of `author`'s may tag, by name.
    fn taggable(&self, author: AgentId) -> BTreeMap<String, AgentId> {
        (self.live_agents.iter())
            .filter(|&(&id, _)| self.may_tag(author, id))
            .map(|(&id, live)| (live.who.name.to_string(), id))
            .collect()
    }
}

impl Actor {
    /// Post `said`, and tell whom it tags; certified on return. `turn`: the agent's own turn
    /// says it, so it may answer a request.
    pub(crate) fn post(&self, said: Said, turn: bool) -> Result<Posting, ExarchFailure> {
        let (names, themes) = tags(&said.text);
        let (mentions, answers) = {
            let guard = self.exarchate().lock()?;
            let _ = self.stands(&guard)?;
            let taggable = guard.taggable(self.id());
            let mentions: BTreeMap<_, _> = (names.into_iter())
                .map(|name| match taggable.get(&name) {
                    Some(&id) => Ok((name, id)),
                    None => Err(BoardFailure::NotTaggable {
                        name,
                        others: taggable.keys().cloned().collect(),
                    }),
                })
                .collect::<Result<_, _>>()?;
            let parent = self.who.parent_id();
            let to_parent = turn && mentions.values().any(|&id| Some(id) == parent);
            let answers = guard.view(&self.who)?.mail().answering();
            drop(guard);
            (mentions, answers.filter(|_| to_parent))
        };
        if said.audience == Audience::Private && mentions.is_empty() {
            return Err(BoardFailure::ToNobody.into());
        }
        self.publish(said, mentions, themes, answers, |guard, posting| {
            self.tell(guard, posting)
        })
    }

    /// The line of a post: with the author's row, unless it has ended since it wrote it.
    pub(super) fn tell(
        &self,
        guard: &mut Guard<'_>,
        posting: &Posting,
    ) -> Result<u64, Unavailable> {
        let row = self.stands(guard).is_ok().then(|| {
            SideRow::from(ViewEvent::HarnessCall {
                verb: EnquiryAction::Post,
                subject: Some(posting.id.to_string()),
                outcome: Ok(posting.opening().0),
            })
        });
        let pre = guard.log.pre(now_unix_ms());
        let rows = row.into_iter().collect();
        let told = pre.post(posting, rows, |to| guard.live_agent(to).is_ok());
        let line = guard.append(Line::Decision(told), None, None)?.number;
        crate::crash::hit(Point::PostCommitted);
        Ok(line)
    }

    /// Put `said` on the board, and write its `line` before any other post is made.
    pub(super) fn publish(
        &self,
        said: Said,
        mentions: BTreeMap<String, AgentId>,
        themes: BTreeSet<String>,
        answers: Option<PostId>,
        line: impl FnOnce(&mut Guard<'_>, &Posting) -> Result<u64, Unavailable>,
    ) -> Result<Posting, ExarchFailure> {
        let guard = self.exarchate().lock()?;
        // At least above what the log names, whatever became of the file.
        let id = PostingId(guard.log.postings().0 + 1);
        let answers = answers.map(|line| (line, guard.log.post_of(line)));
        drop(guard);
        let new = Posting {
            id,
            at_ms: now_unix_ms(),
            author: self.id(),
            name: self.name().into(),
            audience: said.audience,
            answers,
            mentions,
            themes,
            text: said.text,
            value: said.value,
        };
        let (posting, line) = self.exarchate().board().post(new, |posting| {
            crate::crash::hit(Point::PostWritten);
            let line = line(&mut self.exarchate().lock()?, &posting)?;
            Ok::<_, Unavailable>((posting, line))
        })??;
        self.exarchate().certify(line)?;
        Ok(posting)
    }
}
