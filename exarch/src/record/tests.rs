use super::*;
use ral_core::carrier::Disconnect;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolFailure, Reason};
use ral_core::protocol::Fault;

/// The pending post of `state` whose sender `wanted` accepts.
pub(crate) fn pending_post(state: &ControlState, wanted: impl Fn(&Sender) -> bool) -> PostId {
    state
        .mail()
        .pending()
        .find(|(_, post)| wanted(&post.sender))
        .map(|(id, _)| id)
        .expect("the fixture holds such a post")
}

/// A physical line sealing `body`, which need not be one an exarchate would write.
pub(crate) fn sealed(body: &str) -> String {
    format!(
        "{{\"sum\":\"{}\",\"commit\":{body}}}\n",
        Checksum::of(body.as_bytes())
    )
}

/// The line of a private post that says "hi".
pub(crate) fn post_line(from: AgentId, to: Vec<AgentId>, rows: Vec<SideRow>) -> Decision {
    Decision::Post {
        posting: PostingId(1),
        from,
        audience: Audience::Private,
        to,
        text: "hi".into(),
        rows,
    }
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

/// What a listener born at `cursor` hears.
pub(crate) fn listening(cursor: &str) -> Listening {
    Listening {
        server: "https://mcp.example.com/mcp".parse().unwrap(),
        event: "issues.changed".into(),
        arguments: ral_core::data::datum::record_map(Vec::new()),
        cursor: cursor.into(),
        prompt: "say what changed".into(),
    }
}
