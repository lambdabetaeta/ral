//! A call to a tool the request did not advertise.

use super::*;
use crate::agent::testkit::{chat_trunk, open_tool_batch, ral_call};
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
        let (tx, rx) = crate::bus::channel();
        let emit = Emitter::new(tx, session.id());
        open_tool_batch(&mut session, vec![call.clone()]);
        session.couple(&emit);
        let unknown = format!("unknown tool `{}`", call.fn_name);
        tools::dispatch(&mut session, &SessionScope::default().child(), call, &emit).unwrap();
        let records = crate::bus::drain_records(&rx);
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
