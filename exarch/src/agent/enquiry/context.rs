//! The context family of the enquiries.

use crate::enquiry::{Evict, Note, Survey};
use crate::failure::{ContextFailure, ExarchFailure};
use crate::record::context::ContextSurvey;
use crate::record::{AgentLog, EditAuthority, Eviction, NonEmpty, Transcript};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::shell::runtime::no_enquiry_handler;

use super::{AgentEnquiries, Call, EnquiryAction, recording, refuse, sync_answer};

#[derive(Clone, Copy)]
pub(super) enum TranscriptOp {
    Read,
    Grep,
}

impl TranscriptOp {
    fn label(self) -> &'static str {
        match self {
            Self::Read => "exarch-transcript `read",
            Self::Grep => "exarch-transcript `grep",
        }
    }

    fn hint_for(self, cause: &ContextFailure) -> Option<&'static str> {
        match (self, cause) {
            (Self::Read, ContextFailure::EmptySelection) => {
                Some("`!{range a b}` builds a run of ids")
            }
            (Self::Grep, ContextFailure::EmptySelection) => {
                Some("omit turns to search the whole transcript")
            }
            (Self::Read | Self::Grep, ContextFailure::CurrentlyWritten(_)) => {
                Some("it is the one turn the transcript cannot read back yet")
            }
            _ => None,
        }
    }
}

impl AgentEnquiries {
    pub(super) fn context_survey(&self) -> Result<ContextSurvey, Error> {
        let body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        Ok(body.log.context().context_survey())
    }

    /// Locate against the loan, then release it before reading files.
    pub(super) fn locate_then_read<P>(
        &self,
        op: Option<TranscriptOp>,
        locate: impl FnOnce(&mut AgentLog) -> Result<P, ContextFailure>,
        read: impl FnOnce(P) -> Result<FOValue, ContextFailure>,
    ) -> Result<FOValue, Error> {
        let located = {
            let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
            locate(&mut body.log)
        };
        located.and_then(read).map_err(|cause| {
            let hint = op.and_then(|op| op.hint_for(&cause));
            let error = super::failure(&ExarchFailure::Context(cause)).with_hints(hint);
            match op {
                Some(op) => error.with_context(op.label()),
                None => error,
            }
        })
    }

    pub(super) fn context_evict(
        &self,
        Evict {
            span,
            note: Note(note),
        }: Evict,
    ) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let act = EnquiryAction::ContextEvict;
        let subject = span.to_string();
        let subject = Some(subject.as_str());
        body.log.context().resolve_cut(span).map_err(|cause| {
            let hint = matches!(cause, ContextFailure::CurrentlyWritten(_))
                .then_some("an eviction keeps the work in hand");
            let error = super::failure(&ExarchFailure::Context(cause))
                .with_context("exarch-context `evict")
                .with_hints(hint);
            refuse(&mut body.log, act, subject, error)
        })?;
        let stand = if span.is_single() { "stands" } else { "stand" };
        let row = Call::row(
            act,
            subject,
            format!("note {note}"),
            false,
            format!("{span} now {stand} under your note"),
        );
        drop(
            body.log
                .record_line(NonEmpty {
                    first: Transcript::Evicted(Eviction {
                        span,
                        note: Some(note),
                        by: EditAuthority::Model,
                    })
                    .into(),
                    rest: row.into(),
                })
                .map_err(|why| recording(&why))?,
        );
        self.call.stood(act, subject);
        sync_answer(&body.log)?;
        Ok(Survey::from(body.log.context().context_survey()).encode())
    }
}
