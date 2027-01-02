//! The context family of the enquiries.

use crate::agent::gauge::judge::{Reading, thousands};
use crate::agent::nudge::IdleQuestion;
use crate::enquiry::{Grep, GrepScope};
use crate::failure::{ContextFailure, ExarchFailure};
use crate::record::{LocalTranscript, NonEmpty, RecordedGist, Span};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use std::fmt::Write as _;

use super::{Dispatch, EnquiryAction, recording, refuse};

fn refused(verb: &'static str, cause: ContextFailure) -> Error {
    super::failure(&ExarchFailure::Context(cause)).with_context(verb)
}

impl Dispatch<'_> {
    fn reading(&self) -> Result<Reading, Error> {
        let window = self
            .owner
            .address()
            .inspect(|view| view.model().window())
            .map_err(|why| recording(&why))?;
        let tools = self.fleet.launch.policy.tools;
        let reader = self.body.client.reader(tools, self.search);
        Ok(self.body.reading(&reader, window))
    }

    pub(super) fn context_list(&self) -> FOValue {
        let rate = self.body.gauges.rate();
        let context = self.body.log.context();
        context.listed(|bytes| rate.tokens(bytes)).encode()
    }

    pub(super) fn context_open(&self, of: Span) -> Result<FOValue, Error> {
        let rate = self.body.gauges.rate();
        let context = self.body.log.context();
        context
            .opened(of, |bytes| rate.tokens(bytes))
            .map(Datum::encode)
            .map_err(|cause| refused("exarch-context `open", cause))
    }

    pub(super) fn context_read(&self, of: Span) -> Result<FOValue, Error> {
        self.body
            .log
            .context()
            .read_transcript(of)
            .map(Datum::encode)
            .map_err(|cause| refused("exarch-context `read", cause))
    }

    pub(super) fn context_grep(&self, Grep { pattern, scope }: &Grep) -> Result<FOValue, Error> {
        let span = match scope {
            GrepScope::All => None,
            GrepScope::Only(of) => Some(*of),
        };
        self.body
            .log
            .context()
            .grep_transcript(pattern, span)
            .map(Datum::encode)
            .map_err(|cause| refused("exarch-context `grep", cause))
    }

    pub(super) fn context_gist(
        &mut self,
        mut gists: NonEmpty<RecordedGist>,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::Gist;
        let all = gists
            .iter()
            .fold(gists.first.span, |all, gist| all.hull(gist.span));
        let turns: Vec<_> = gists.iter().map(|gist| gist.span.to_string()).collect();
        let turns = turns.join(", ");
        // Also where a count since the nudge says that there is more room.
        let fill =
            self.body.nudges.history.one_is_enough() || self.reading()?.past_forced_threshold();
        let filled = self.body.log.context().gistable(&gists, fill);
        let filled = filled.map_err(|cause| {
            let error = refused("exarch-context `gist", cause);
            refuse(self.owner, act, Some(&turns), error)
        })?;
        let subject = format!("{turns}, {}", self.body.log.context().when(all));
        let subject = Some(subject.as_str());
        let count = gists.iter().count();
        let taken = if count == 1 {
            "1 gist taken".into()
        } else {
            format!("{count} gists taken")
        };
        let under = filled
            .iter()
            .map(|copy| copy.span)
            .reduce(Span::hull)
            .map(|span| (filled.len(), span));
        gists.rest.extend(filled);
        let given = LocalTranscript::Gisted { gists };
        self.stand(Some(given.into()), act, subject, taken.clone())?;
        let reading = self.reading()?;
        // exarch's own question ends with a list that suffices.
        if self.body.nudges.asking() && reading.suffices() {
            self.body.nudges.question = IdleQuestion::Asking(0);
        }
        let mut answer = self.reckoning(&taken, reading);
        if let Some((count, span)) = under {
            let _ = write!(
                answer,
                "\nThere is little room, so exarch filled in copied gists under your list: \
                 {count}, over {span}. Give your own for them when you can."
            );
        }
        Ok(answer.encode())
    }

    /// Report projected context use and the largest whole stretch if the fold falls short.
    fn reckoning(&self, taken: &str, reading: Reading) -> String {
        let mut answer = format!(
            "{taken}.\nOnce all your gists are shown, your context goes from {} to about {} tokens.",
            thousands(reading.used),
            thousands(reading.after_fold)
        );
        if !reading.suffices() {
            let _ = write!(answer, "\nThe aim is {}", thousands(reading.target()));
            if let Some((span, bytes)) = self.body.log.context().largest_whole() {
                let tokens = thousands(self.body.gauges.rate().tokens(bytes));
                let _ = write!(
                    answer,
                    "; the largest stretch still whole is {span}, {tokens}"
                );
            }
            answer.push('.');
        }
        answer
    }
}
