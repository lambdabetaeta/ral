use super::*;
use serde_json::json;

mod invalid;

#[test]
fn parse_truncates_oversize_description() {
    let big = "x".repeat(DESCRIPTION_MAX + 1);
    let a = parse_args(&json!({
        "command": "pwd",
        "description": big,
    }))
    .unwrap();
    assert_eq!(a.description, "x".repeat(DESCRIPTION_MAX) + "...");
}

#[test]
fn parse_timeout_null_takes_default() {
    let a = parse_args(&json!({
        "command": "pwd",
        "description": "noop",
        "timeout_secs": null,
    }))
    .unwrap();
    assert_eq!(a.timeout_secs, CALL_TIMEOUT_SECS);
}

#[test]
fn malformed_arguments_are_rejected() {
    for input in [
        json!({ "description": "x" }),
        json!({ "cmd": "pwd", "description": "x" }),
        json!({ "command": 3, "description": "x" }),
        json!("oops"),
        json!({ "command": "pwd" }),
        json!({ "command": "pwd", "description": "   " }),
        json!({ "command": "pwd", "description": "first\nsecond" }),
        // Zero parses as a `u64`, and an integral float is not one to serde.
        json!({ "command": "pwd", "description": "x", "timeout_secs": 0 }),
        json!({ "command": "pwd", "description": "x", "timeout_secs": -5 }),
        json!({ "command": "pwd", "description": "x", "timeout_secs": 5.0 }),
        json!({ "command": "pwd", "description": "x", "timeout_secs": "30" }),
    ] {
        assert!(parse_args(&input).is_err(), "{input}");
    }
}

#[test]
fn dispatch_stages_a_reply_through_the_loan_and_returns_the_body() {
    use crate::agent::testkit::{observe, open_tool_batch, ral_call, trunk};
    use crate::record::{Record, Transcript};
    use ral_core::data::FOValue;

    let mut session = trunk(true);
    session.seed("answer me".into());
    let _exchange = session.take_exchange().expect("the root takes its seed");
    let call = ral_call("reply", "exarch-agents `reply 'loaned'");
    let feed = observe(&session);
    open_tool_batch(&mut session, vec![call.clone()]);
    dispatch(
        call.call_id,
        &call.fn_arguments,
        &mut session,
        &ral_core::process::SessionScope::default().child(),
    )
    .unwrap();
    assert_eq!(
        session.body.reply,
        Some(FOValue::String {
            value: "loaned".into()
        })
    );
    assert!(
        session
            .address()
            .inspect(|view| view.report().is_none())
            .unwrap(),
        "only the batch boundary publishes a reply"
    );
    let records = crate::bus::drain_records(feed.rx());
    assert!(
        matches!(
            records.as_slice(),
            [.., Record::Transcript(Transcript::ToolResult(result)), Record::Display(Display::Verdict { .. })]
                if result.id == "reply" && result.content.contains("EXIT: 0")
        ),
        "{records:?}"
    );
}
