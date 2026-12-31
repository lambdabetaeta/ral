//! Dispatch of the tools a request advertises ([`crate::provider::tools`]):
//! `ral`, and `thinking` under `--thinking-tool`.
//!
//! Everything else the model reaches — spawning a sub-agent, messaging one,
//! scheduling a wakeup, replying — is an ordinary ral builtin in
//! `shell_eval/builtins/harness.rs`, answered by [`crate::agent::enquiry`].

use crate::agent::Agent;
use crate::exarchate::Uncommitted;
use crate::provider::ToolCall;
use crate::provider::tools::{RAL, THINKING};
use crate::record::{Forensic, ToolResult};
use ral_core::process::Scope;
use serde_json::Value;

mod ral;
mod thinking;

/// Answer one call; an unoffered name is unknown. Whether it ran.
pub(super) fn dispatch(
    session: &mut Agent,
    exchange: &Scope,
    call: ToolCall,
) -> Result<bool, Uncommitted> {
    let ToolCall {
        call_id,
        fn_name,
        fn_arguments,
        ..
    } = call;
    let offered = session.fleet.launch.policy.tools.contains(&fn_name);
    match (offered, fn_name.as_str()) {
        (true, name) if name == RAL.name => {
            ral::dispatch(call_id, &fn_arguments, session, exchange)
        }
        (true, name) if name == THINKING.name => {
            thinking::dispatch(call_id, &fn_arguments, session)
        }
        _ => reject(session, call_id, format!("unknown tool `{fn_name}`")),
    }
}

/// Answer a call that does not run with an error the model and the forensic lane
/// both see.
pub(super) fn reject(session: &mut Agent, id: String, text: String) -> Result<bool, Uncommitted> {
    let shown = Forensic::Error { text: text.clone() }.into();
    let result = ToolResult { id, content: text };
    (session.body.log.answer_call(shown, result)).map(|()| false)
}

/// A required string field of the model's input, or the reason it is not one.
/// The reason says what was received, so the model can correct the call: the
/// fields it sent when the field is absent, the field's name when it is not a
/// string.
pub(crate) fn required_str<'a>(input: &'a Value, field: &str) -> Result<&'a str, String> {
    let object = input
        .as_object()
        .ok_or_else(|| "tool input is not a JSON object".to_string())?;
    match object.get(field) {
        None => {
            let received = if object.is_empty() {
                "no fields".to_string()
            } else {
                object
                    .keys()
                    .map(|key| format!("`{key}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Err(format!(
                "missing required string field `{field}`; got {received}"
            ))
        }
        Some(value) => value
            .as_str()
            .ok_or_else(|| format!("field `{field}` must be a string")),
    }
}

/// The result a malformed call earns.
pub(crate) fn input_error(reason: &str) -> String {
    format!("tool input error: {reason}\nexpected an object matching the tool's schema")
}
