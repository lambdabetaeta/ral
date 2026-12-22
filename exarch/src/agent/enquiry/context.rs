//! The context family of the enquiries.

use crate::bus::AgentLog;
use crate::enquiry::{Evict, Note, Survey};
use crate::failure::{ContextFailure, ExarchFailure};
use crate::record::{EditAuthority, Eviction, LocalTranscript};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;

use super::{Dispatch, EnquiryAction, refuse, sync_answer};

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

impl Dispatch<'_> {
    pub(super) fn context_survey(&self) -> FOValue {
        Survey::from(self.body.log.context().context_survey()).encode()
    }

    pub(super) fn locate_then_read<P>(
        &mut self,
        op: Option<TranscriptOp>,
        locate: impl FnOnce(&mut AgentLog) -> Result<P, ContextFailure>,
        read: impl FnOnce(P) -> Result<FOValue, ContextFailure>,
    ) -> Result<FOValue, Error> {
        locate(&mut self.body.log).and_then(read).map_err(|cause| {
            let hint = op.and_then(|op| op.hint_for(&cause));
            let error = super::failure(&ExarchFailure::Context(cause)).with_hints(hint);
            match op {
                Some(op) => error.with_context(op.label()),
                None => error,
            }
        })
    }

    pub(super) fn context_evict(
        &mut self,
        Evict {
            span,
            note: Note(note),
        }: Evict,
    ) -> Result<FOValue, Error> {
        let act = EnquiryAction::ContextEvict;
        let subject = span.to_string();
        let subject = Some(subject.as_str());
        self.body.log.context().resolve_cut(span).map_err(|cause| {
            let hint = matches!(cause, ContextFailure::CurrentlyWritten(_))
                .then_some("an eviction keeps the work in hand");
            let error = super::failure(&ExarchFailure::Context(cause))
                .with_context("exarch-context `evict")
                .with_hints(hint);
            refuse(&mut self.body.log, act, subject, error)
        })?;
        let stand = if span.is_single() { "stands" } else { "stand" };
        let payload = format!("note {note}");
        let evicted = LocalTranscript::Evicted(Eviction {
            span,
            note: Some(note),
            by: EditAuthority::Model,
        });
        self.stand(
            Some(evicted.into()),
            act,
            subject,
            payload,
            format!("{span} now {stand} under your note"),
        )?;
        sync_answer(&self.body.log)?;
        Ok(self.context_survey())
    }
}
