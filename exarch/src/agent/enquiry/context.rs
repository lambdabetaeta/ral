//! The context family of the enquiries.

use crate::agent::gauge::judge::{Reading, thousands};
use crate::enquiry::{Grep, Over};
use crate::failure::{ContextFailure, ExarchFailure};
use crate::record::{LocalTranscript, NonEmpty, Outlook, Span, Stretch};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use std::fmt::Write as _;

use super::{Dispatch, EnquiryAction, recording, refuse, sync_answer};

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
        Ok(self.body.reading(window))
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

    pub(super) fn context_grep(&self, Grep { pattern, over }: &Grep) -> Result<FOValue, Error> {
        let over = match over {
            Over::All => None,
            Over::Only(of) => Some(*of),
        };
        self.body
            .log
            .context()
            .grep_transcript(pattern, over)
            .map(Datum::encode)
            .map_err(|cause| refused("exarch-context `grep", cause))
    }

    pub(super) fn context_gist(&mut self, mut gists: NonEmpty<Stretch>) -> Result<FOValue, Error> {
        let act = EnquiryAction::Gist;
        let all = gists
            .iter()
            .fold(gists.first.span, |all, gist| all.hull(gist.span));
        let subject = all.to_string();
        let subject = Some(subject.as_str());
        // Past the brink one gist over everything is enough.
        let fill = self.reading()?.past_brink();
        let filled = self.body.log.context().gistable(&gists, fill);
        let filled = filled.map_err(|cause| {
            let error = refused("exarch-context `gist", cause);
            refuse(&mut self.body.log, act, subject, error)
        })?;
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
        self.stand(
            Some(given.into()),
            act,
            subject,
            taken.clone(),
            taken.clone(),
        )?;
        let reading = self.reading()?;
        // An exchange that nobody asked for ends with a list that suffices.
        if reading.suffices() {
            self.body.nudges.unattended = self.body.nudges.unattended.map(|_| 0);
        }
        sync_answer(&self.body.log)?;
        let mut answer = self.reckoning(&taken, reading.aim());
        if let Some((count, span)) = under {
            let _ = write!(
                answer,
                "\nThere is little room, so exarch filled in copied gists under your list: \
                 {count}, over {span}. Give your own for them when you can."
            );
        }
        Ok(answer.encode())
    }

    /// What the gists just taken make of the context at the next fold, and
    /// where that stays above a fifth of the window, what is still whole.
    fn reckoning(&self, taken: &str, aim: u64) -> String {
        let rate = self.body.gauges.rate();
        let Outlook {
            now,
            folded,
            largest,
        } = self.body.log.context().outlook(&self.body.client);
        let (now, folded) = (rate.tokens(now), rate.tokens(folded));
        let mut answer = format!(
            "{taken}.\nAt the next fold your context goes from {} to {} tokens.",
            thousands(now),
            thousands(folded)
        );
        if folded > aim {
            let _ = write!(answer, "\nThe aim is {}", thousands(aim));
            if let Some((span, bytes)) = largest {
                let tokens = thousands(rate.tokens(bytes));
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
