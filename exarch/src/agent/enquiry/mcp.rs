//! `mcp-list` and `mcp-call`: the requests leave from the host, so no token reaches a shell.

use super::{Dispatch, EnquiryAction, failure, refuse};
use crate::enquiry::McpCall;
use crate::failure::{ExarchFailure, McpFailure};
use crate::mcp::{Address, Server};
use crate::record::escape_line_breaks;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::process::Scope;

fn told(why: McpFailure, asked: &str) -> Error {
    failure(&ExarchFailure::Mcp(why)).with_context(asked)
}

impl Dispatch<'_> {
    pub(super) fn mcp_list(&self, address: &Address, within: &Scope) -> Result<FOValue, Error> {
        let token = &self.fleet.launch.policy.mcp_token;
        Server::at(address, token, within)
            .and_then(|server| server.list())
            .map(Datum::encode)
            .map_err(|why| told(why, &format!("mcp-list {address}")))
    }

    /// The act's row is certified before the call is sent, so a crash cannot hide it.
    pub(super) fn mcp_call(&mut self, call: &McpCall, within: &Scope) -> Result<FOValue, Error> {
        let act = EnquiryAction::McpCall;
        let subject = format!("'{}' at {}", escape_line_breaks(&call.tool), call.address);
        let asked = format!("mcp-call {subject}");
        let token = &self.fleet.launch.policy.mcp_token;
        let server = Server::at(&call.address, token, within);
        let prepared = server.and_then(|server| {
            let request = server.prepare(&call.tool, &call.arguments)?;
            Ok((server, request))
        });
        let (server, request) =
            prepared.map_err(|why| refuse(self.owner, act, Some(&subject), told(why, &asked)))?;
        self.stand(None, act, Some(&subject), String::new())?;
        // Stopped or dismissed meanwhile, it sends nothing more.
        let stands = within.poll();
        let sent = (stands.map_err(|over| McpFailure::Unrun(over.cause.message().into())))
            .and_then(|()| server.send(request));
        sent.map(Datum::encode).map_err(|why| {
            if matches!(why, McpFailure::Unrun(_) | McpFailure::Refused(_)) {
                // The audit is not to say of it that it may have run.
                self.acts.pop();
            }
            told(why, &asked)
        })
    }
}
