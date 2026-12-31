//! A call to a tool the request did not advertise.

use super::*;
use crate::agent::testkit::{chat_trunk, here, open_tool_batch, ral_call, records_after};
use crate::record::{Forensic, Record, Transcript};
use ral_core::process::SessionScope;

#[test]
fn an_unoffered_tool_is_answered_as_unknown_and_noted() {
    let bash = ToolCall {
        call_id: "c1".into(),
        fn_name: "bash".into(),
        fn_arguments: serde_json::json!({}),
        thought_signatures: None,
    };
    // A chat agent offers nothing, `ral` included.
    for (mut session, call) in [
        (Agent::for_test("system").unwrap(), bash),
        (chat_trunk(), ral_call("c1", "pwd")),
    ] {
        open_tool_batch(&mut session, vec![call.clone()]);
        let since = here(&session.fleet.exarchate);
        let unknown = format!("unknown tool `{}`", call.fn_name);
        tools::dispatch(&mut session, &SessionScope::default().child(), call).unwrap();
        let records = records_after(&session.fleet.exarchate, since);
        assert!(
            matches!(
                records.as_slice(),
                [Record::Forensic(Forensic::Error { text }), Record::Transcript(Transcript::ToolResult(result))]
                    if text == &unknown && result.id == "c1" && &result.content == text
            ),
            "{records:?}"
        );
    }
}
