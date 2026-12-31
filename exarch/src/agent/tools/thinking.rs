//! `thinking` — a relay: the model's thought, recorded on the deliberation
//! lane and answered only `relayed`, so it may narrate between calls without
//! ending its turn.

use super::{input_error, reject, required_str};
use crate::agent::Agent;
use crate::exarchate::Uncommitted;
use crate::record::{ToolResult, ViewEvent};
use serde_json::Value;

const ACK: &str = "relayed";

fn thought(input: &Value) -> Result<&str, String> {
    let text = required_str(input, "thought")?;
    if text.trim().is_empty() {
        return Err("`thought` must be non-empty".to_string());
    }
    Ok(text)
}

/// Relay it. Whether there was a thought.
pub(super) fn dispatch(
    id: String,
    input: &Value,
    session: &mut Agent,
) -> Result<bool, Uncommitted> {
    match thought(input) {
        Ok(text) => (session.body.log)
            .answer_call(
                ViewEvent::Thinking {
                    text: text.trim_end().into(),
                }
                .into(),
                ToolResult {
                    id,
                    content: ACK.to_string(),
                },
            )
            .map(|()| true),
        Err(reason) => reject(session, id, input_error(&reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_a_blank_thought() {
        let e = thought(&json!({ "thought": "   \n" })).unwrap_err();
        assert!(e.contains("`thought`"));
    }
}
