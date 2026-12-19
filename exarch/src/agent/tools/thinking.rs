//! `thinking` — a relay: the model's thought, recorded on the deliberation
//! lane and answered with nothing, so it may narrate between calls without
//! ending its turn.

use super::{input_error, required_str};
use crate::agent::Agent;
use crate::record::{Display, Forensic, ToolResult, Uncommitted};
use serde_json::Value;

const ACK: &str = "relayed";

fn thought(input: &Value) -> Result<&str, String> {
    let text = required_str(input, "thought")?;
    if text.trim().is_empty() {
        return Err("`thought` must be non-empty".to_string());
    }
    Ok(text)
}

pub(super) fn dispatch(id: String, input: &Value, session: &mut Agent) -> Result<(), Uncommitted> {
    let (shown, content) = match thought(input) {
        Ok(text) => (
            Display::Thinking {
                text: format!("{}\n", text.trim_end()),
            }
            .into(),
            ACK.to_string(),
        ),
        Err(reason) => {
            let text = input_error(&reason);
            (Forensic::Error { text: text.clone() }.into(), text)
        }
    };
    session
        .body
        .log
        .answer_call(shown, ToolResult { id, content })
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
