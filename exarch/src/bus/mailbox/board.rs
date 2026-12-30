//! Posting on the board: the post is durable first, then its line, before any other post is made.
//! The board's lock is taken before the run's, so no holder of a [`Guard`] may touch the board.

use super::super::run::Guard;
use super::Actor;
use crate::app::now_unix_ms;
use crate::crash::Point;
use crate::failure::{BoardFailure, ExarchFailure};
use crate::record::posting::{Posting, Said, tags};
use crate::record::{
    AgentId, Audience, EnquiryAction, Line, PostingId, SideRow, Unavailable, ViewEvent,
};
use std::collections::BTreeMap;

impl Guard<'_> {
    /// The agents that a post may tag, by name.
    fn taggable(&self) -> BTreeMap<String, AgentId> {
        (self.live_agents.iter())
            .filter(|&(&id, live)| {
                live.attached && !live.who.listens() && self.live_agent(id).is_ok()
            })
            .map(|(&id, live)| (live.who.name.to_string(), id))
            .collect()
    }

    /// Write the line that tells of `posting`.
    fn tell(&mut self, posting: &Posting, rows: Vec<SideRow>) -> Result<u64, Unavailable> {
        let pre = self.log.pre(now_unix_ms());
        let told = pre.post(posting, rows, |to| self.live_agent(to).is_ok());
        let line = self.append(Line::Decision(told), None, None)?.number;
        crate::crash::hit(Point::PostCommitted);
        Ok(line)
    }
}

impl Actor {
    /// Post `said`, and tell whom it tags; certified on return.
    pub(crate) fn post(&self, said: Said) -> Result<Posting, ExarchFailure> {
        let new = {
            let guard = self.run().lock()?;
            let _ = self.stands(&guard)?;
            let taggable = guard.taggable();
            let (names, themes) = tags(&said.text);
            let mentions: BTreeMap<_, _> = (names.into_iter())
                .map(|name| match taggable.get(&name) {
                    Some(&id) => Ok((name, id)),
                    None => Err(BoardFailure::NotTaggable {
                        name,
                        others: taggable.keys().cloned().collect(),
                    }),
                })
                .collect::<Result<_, _>>()?;
            if said.audience == Audience::Private && mentions.is_empty() {
                return Err(BoardFailure::ToNobody.into());
            }
            Posting {
                id: PostingId(guard.log.postings().0 + 1),
                at_ms: now_unix_ms(),
                author: self.id(),
                name: self.name().into(),
                audience: said.audience,
                answers: None,
                mentions,
                themes,
                text: said.text,
                value: said.value,
            }
        };
        self.publish(new, |guard, posting| self.tell(guard, posting))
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
        guard.tell(posting, row.into_iter().collect())
    }

    /// Put `new` on the board, and write its `line` before any other post is made.
    pub(super) fn publish(
        &self,
        new: Posting,
        line: impl FnOnce(&mut Guard<'_>, &Posting) -> Result<u64, Unavailable>,
    ) -> Result<Posting, ExarchFailure> {
        let (posting, line) = self.run().board().post(new, |posting| {
            crate::crash::hit(Point::PostWritten);
            let line = line(&mut self.run().lock()?, &posting)?;
            Ok::<_, Unavailable>((posting, line))
        })??;
        self.run().certify(line)?;
        Ok(posting)
    }
}
