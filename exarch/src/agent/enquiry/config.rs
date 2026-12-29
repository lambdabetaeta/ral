//! `exarch-config`: the person is asked for a change of a config file.

use super::{Dispatch, EnquiryAction, failure, recording, refuse};
use crate::enquiry::ConfigRequest;
use crate::failure::{AgentFailure, ExarchFailure};
use crate::record::LocalControl;
use ral_core::data::FOValue;
use ral_core::error::Error;

/// More of a rationale than this, in bytes, nobody reads.
const RATIONALE: usize = 1000;

impl Dispatch<'_> {
    /// Leave the proposal for the person, in place of this agent's last.
    pub(super) fn propose(&mut self, asked: ConfigRequest) -> Result<FOValue, Error> {
        let ConfigRequest {
            file,
            text,
            rationale,
        } = asked;
        let (act, subject) = (EnquiryAction::Config, file.to_string());
        let propose = self.fleet.launch.policy.propose.as_ref();
        let proposal = if self.owner.address().parent().is_some() {
            Err("only an agent that answers to the person may ask: tell your parent".into())
        } else if rationale.trim().is_empty() || rationale.len() > RATIONALE {
            Err(format!("the rationale is one to {RATIONALE} bytes long"))
        } else if let Some(propose) = propose {
            propose(
                file,
                text,
                rationale,
                self.body.client.selected().model.clone(),
            )
        } else {
            Err(
                "nobody can be asked here: a window on an exarchate whose shells are on this \
                 computer shows such a question. Say in your answer which line to add"
                    .into(),
            )
        };
        let proposal = proposal.map_err(|why| {
            let why = failure(&ExarchFailure::Agent(AgentFailure::Unproposed(why)));
            refuse(&mut self.body.log, act, Some(&subject), why)
        })?;
        let row = Self::row(act, Some(&subject), Ok(proposal.rationale.clone()));
        let asked = LocalControl::Proposed(Some(Box::new(proposal)));
        (self.owner.control(asked, vec![row])).map_err(|why| recording(&why))?;
        self.stood(act, Some(&subject), None);
        Ok(FOValue::Unit)
    }
}
