//! Malformed calls get an answer without dispatch; writer failures get none.

use super::*;
use crate::agent::testkit::{open_tool_batch, ral_call};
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
    let feed = crate::agent::testkit::observe(&session);
    let rx = feed.rx();
    owe_call(&mut session, &input);
    crate::bus::drain_records(rx);
    call(&mut session, &input).unwrap();
    let records = crate::bus::drain_records(rx);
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
    assert_eq!(session.body.reply, None, "nothing ran");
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
        assert_eq!(session.body.reply, None, "nothing ran");
    }
}
