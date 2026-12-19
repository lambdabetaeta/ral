//! `ral` — the tool every agent is offered: evaluate ral source against the
//! session's live shell, synchronously. Malformed input never reaches it.

use super::{input_error, required_str};
use crate::agent::Agent;
use crate::bus::Emitter;
use crate::provider::tools::{CALL_TIMEOUT_SECS, COMMAND, DESCRIPTION_MAX, RAL_TOOL};
use crate::record::{Display, INVALID_INPUT, ToolResult, Uncommitted};
use ral_core::process::Scope;
use serde_json::Value;

#[cfg_attr(test, derive(Debug))]
struct RalArgs {
    command: String,
    /// The rail's collapsed label, with the full `command` behind it.
    description: String,
    timeout_secs: u64,
}

/// Parse the model's JSON, or a reason short enough for the rail's error block.
fn parse_args(input: &Value) -> Result<RalArgs, String> {
    let command = required_str(input, COMMAND)?.to_string();
    let description = required_str(input, "description")?.trim().to_string();
    if description.is_empty() {
        return Err("`description` must be non-empty".to_string());
    }
    if description.contains('\n') {
        return Err("`description` must be a single line (no newlines)".to_string());
    }
    let description = if description.chars().count() > DESCRIPTION_MAX {
        description
            .chars()
            .take(DESCRIPTION_MAX)
            .collect::<String>()
            + "..."
    } else {
        description
    };
    // Absent or `null` takes the default, anything else must be a `u64`: a bare
    // `as_u64` lookup could not tell those apart from present-but-junk.
    let timeout_secs = match input.get("timeout_secs") {
        None | Some(Value::Null) => CALL_TIMEOUT_SECS,
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| "`timeout_secs` must be a positive integer".to_string())?;
            if n < 1 {
                return Err("`timeout_secs` must be ≥1".to_string());
            }
            n
        }
    };
    Ok(RalArgs {
        command,
        description,
        timeout_secs,
    })
}

/// Answer a malformed call without dispatching it.
fn invalid_input(id: String, reason: &str, session: &mut Agent) -> Result<(), Uncommitted> {
    session.body.log.answer_call(
        Display::ToolCall {
            tool: RAL_TOOL.into(),
            cmd: INVALID_INPUT.into(),
            summary: None,
        }
        .into(),
        ToolResult {
            id,
            content: input_error(reason),
        },
    )
}

/// Run only after the dispatch is recorded and synced.
pub(super) fn dispatch(
    id: String,
    input: &Value,
    session: &mut Agent,
    exchange: &Scope,
    emit: &Emitter,
) -> Result<(), Uncommitted> {
    let RalArgs {
        command,
        description,
        timeout_secs,
    } = match parse_args(input) {
        Ok(args) => args,
        Err(reason) => return invalid_input(id, &reason, session),
    };
    session
        .body
        .log
        .begin_tool_call(id.clone(), command.clone(), description)?;
    let crate::agent::Evaluated { text, failed } =
        session.ral(exchange, &command, timeout_secs, emit);
    session
        .body
        .log
        .complete_tool_call(ToolResult { id, content: text }, failed)
}

#[cfg(test)]
mod tests;
