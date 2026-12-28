use super::*;
use ral_core::carrier::Disconnect;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolFailure, Reason};
use ral_core::protocol::{Fault, RecordedGrants};

/// The pending post of `state` whose sender `wanted` accepts.
pub(crate) fn pending_post(state: &ControlState, wanted: impl Fn(&Sender) -> bool) -> PostId {
    state
        .mail()
        .pending()
        .find(|(_, post)| wanted(&post.sender))
        .map(|(id, _)| id)
        .expect("the fixture holds such a post")
}

/// A physical line sealing `body`, which need not be one a run would write.
pub(crate) fn sealed(body: &str) -> String {
    format!(
        "{{\"sum\":\"{}\",\"commit\":{body}}}\n",
        Checksum::of(body.as_bytes())
    )
}

/// Deeper than a recursion over a value survives on [`on_a_tiny_stack`], which
/// leaves each level 52 bytes.
pub(crate) const DEEP: usize = 10_000;

pub(crate) fn on_a_tiny_stack(f: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(512 << 10)
            .spawn_scoped(scope, f)
            .expect("a test thread spawns")
            .join()
            .expect("the work finishes");
    });
}

#[test]
fn a_lost_or_refusing_engine_names_its_cause_and_a_reply_drops_its_value() {
    let fault = Fault::from(ral_core::error::Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    ))));
    assert_eq!(
        Cause::disconnected(&Disconnect::Refused(fault.clone())),
        Cause::Refused(fault)
    );
    let dropped = ConnectionFailure::Closed(ConnectionClosed::TransportDropped);
    assert_eq!(
        Cause::disconnected(&Disconnect::Lost(dropped.clone())),
        Cause::Connection(dropped)
    );
    assert_eq!(Status::Replied(5).as_ref().map(drop), Status::Replied(()));
}

/// A booking that listens, due at `next_unix_ms`.
pub(crate) fn listening_schedule(cursor: &str, next_unix_ms: u64) -> Schedule {
    let listening = Listening {
        server: "https://mcp.example.com/mcp".parse().unwrap(),
        event: "issues.changed".into(),
        arguments: ral_core::data::datum::record_map(Vec::new()),
        cursor: cursor.into(),
        every_ms: 60_000,
        grants: RecordedGrants::seal(ral_core::authority::policy::GrantStack::root()),
        selected: ModelSelection::for_test("m"),
    };
    Schedule {
        prompt: "say what changed".into(),
        trigger: "every 1m".into(),
        cron: None,
        next_unix_ms,
        fires: 0,
        origin: ScheduleOrigin::Agent,
        event: Some(Box::new(listening)),
    }
}
