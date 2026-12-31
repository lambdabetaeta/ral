//! The table of who may ask for what, and the only maker of [`Allowed`].

use crate::enquiry::{Ask, Request};
use crate::exarchate::AgentIdentity;
use crate::failure::{AgentFailure, ExarchFailure};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};

/// Why `who` is refused `asked`, if it is; its prompt then does not name it.
pub(in crate::agent) fn refusal(who: &AgentIdentity, asked: Ask) -> Option<AgentFailure> {
    match asked {
        Ask::Give | Ask::Config if !who.listens() => {
            who.parent().map(|_| AgentFailure::PersonsAgent)
        }
        // What strangers wrote reaches no other agent; a wakeup reaches only whoever booked it.
        Ask::Agents | Ask::Board | Ask::Pins | Ask::Give | Ask::Config => {
            who.listens().then_some(AgentFailure::Listener)
        }
        Ask::Schedules | Ask::Context | Ask::Look | Ask::McpList | Ask::McpCall => None,
    }
}

/// A request that [`refusal`] let pass.
pub(crate) struct Allowed(Request);

impl Allowed {
    pub(super) fn into_request(self) -> Request {
        self.0
    }
}

/// What the shell of `who` asks, if such an agent may.
pub(crate) fn decode(req: &FOValue, who: &AgentIdentity) -> Result<Allowed, Error> {
    let request = Request::decode(req).map_err(|cause| {
        Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
            kind: ProtocolData::Request,
            operation: "exarch enquiry".into(),
            cause,
        })))
    })?;
    match refusal(who, Ask::from(&request)) {
        Some(why) => Err(super::failure(&ExarchFailure::Agent(why))),
        None => Ok(Allowed(request)),
    }
}
