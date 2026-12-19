//! The context family of the enquiries.

use crate::enquiry::{Evict, Note, Survey};
use crate::failure::{ContextFailure, ExarchFailure};
use crate::record::context::ContextSurvey;
use crate::record::{AgentLog, EditAuthority, Uncommitted};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::shell::runtime::no_enquiry_handler;

use super::{AgentEnquiries, EnquiryAction};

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
        let payload = format!("note {note}");
        let evicted = body
            .log
            .evict(span, Some(note), EditAuthority::Model)
            .map_err(|why| match why {
                Uncommitted::Refused(cause) => {
                    let hint = matches!(cause, ContextFailure::CurrentlyWritten(_))
                        .then_some("an eviction keeps the work in hand");
                    super::failure(&ExarchFailure::Context(cause))
                        .with_context("exarch-context `evict")
                        .with_hints(hint)
                }
                Uncommitted::Unavailable(why) => {
                    super::failure(&ExarchFailure::Recording(why.failure()))
                }
            });
        self.call.commit_act(
            &body,
            EnquiryAction::ContextEvict,
            Some(&span.to_string()),
            payload,
            evicted.is_err(),
        );
        let survey = evicted.map(|()| body.log.context().context_survey());
        let text = match &survey {
            Ok(survey) => {
                let stand = if span.is_single() { "stands" } else { "stand" };
                format!(
                    "{span} now {stand} under your note; context is now {} serialized bytes",
                    survey.total_bytes
                )
            }
            Err(error) => error.plain(),
        };
        body.log
            .record_emitter()
            .emit_or_end(crate::record::Forensic::HarnessResult { text });
        survey.map(|survey| Survey::from(survey).encode())
    }
}
