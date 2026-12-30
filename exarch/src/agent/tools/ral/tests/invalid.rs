//! Malformed calls get an answer without dispatch; writer failures get none.

use super::*;
use crate::agent::testkit::{here, open_tool_batch, ral_call, records_after};
use crate::record::{Record, Transcript};

fn owe_call(session: &mut Agent, input: &Value) {
    let mut call = ral_call("paired", "");
    call.fn_arguments = input.clone();
    open_tool_batch(session, vec![call]);
}

fn call(session: &mut Agent, input: &Value) -> Result<bool, Uncommitted> {
    dispatch(
        "paired".into(),
        input,
        session,
        &ral_core::process::SessionScope::default().child(),
    )
}

#[test]
fn a_malformed_call_is_recorded_and_answered_without_dispatch() {
    let mut session = Agent::for_test("system").unwrap();
    let input = json!({ "description": "no command" });
    owe_call(&mut session, &input);
    let since = here(&session.fleet.log);
    call(&mut session, &input).unwrap();
    let records = records_after(&session.fleet.log, since);
    assert!(
        matches!(
            records.as_slice(),
            [
                Record::Display(ViewEvent::ToolCall { cmd, summary: None, .. }),
                Record::Transcript(Transcript::ToolResult(result)),
            ] if cmd == INVALID_INPUT && result.id == "paired" && result.content.contains("missing required string field `command`")
        ),
        "{records:?}"
    );
    assert!(unreplied(&session), "nothing ran");
}

fn unreplied(session: &Agent) -> bool {
    let address = session.address();
    address.inspect(|view| view.report().is_none()).unwrap()
}

/// A call whose row cannot be recorded is not made, valid or not.
#[test]
fn an_unrecordable_call_neither_runs_nor_answers() {
    for input in [
        json!({ "description": "no command" }),
        json!({
            "command": "exarch-agents `reply 'unrun'",
            "description": "Stage the answer.",
        }),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        owe_call(&mut session, &input);
        session.emitter().fail_after(0);
        let result = call(&mut session, &input);
        assert!(matches!(result, Err(Uncommitted::Unavailable(_))));
        assert!(unreplied(&session), "nothing ran");
    }
}
