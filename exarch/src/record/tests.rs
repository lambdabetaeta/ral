use super::*;
use ral_core::carrier::Disconnect;
use ral_core::data::json::JsonFormat;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolFailure, Reason};
use ral_core::own::OwnDir;
use ral_core::protocol::WireError;
use std::io::{self, Write as _};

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
        Sum::of(body.as_bytes())
    )
}

/// Seal `line` at `stamp` and append it to the run in `dir`; return the new
/// image and the line's number.
fn append_sealed(dir: &OwnDir, stamp: u64, line: &Line) -> (Vec<u8>, u64) {
    let body = json::RawBody::from_line(stamp, line)
        .unwrap()
        .encode(JsonFormat::Compact);
    let body = std::str::from_utf8(&body).unwrap();
    let mut image = dir.read(RECORD).unwrap();
    let number = image.split_inclusive(|b| *b == b'\n').count() as u64 + 1;
    let sealed = sealed(body);
    dir.append(RECORD)
        .unwrap()
        .write_all(sealed.as_bytes())
        .unwrap();
    image.extend_from_slice(sealed.as_bytes());
    (image, number)
}

pub(crate) fn assert_sealed_refusal(dir: &OwnDir, stamp: u64, line: &Line, reason: &str) {
    let (image, number) = append_sealed(dir, stamp, line);
    let error = recover::scan(dir.open_update(RECORD).unwrap(), dir)
        .err()
        .expect("a sealed line the state does not allow must refuse");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let refusal = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<Refusal>())
        .unwrap_or_else(|| panic!("expected an acceptance refusal: {error}"));
    assert_eq!(refusal.line, number);
    assert!(
        refusal.reason.contains(reason),
        "wanted {reason:?}: {refusal}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), image);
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
    let wire = WireError::from(ral_core::error::Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    ))));
    assert_eq!(
        Cause::disconnected(&Disconnect::Refused(wire.clone())),
        Cause::Refused(wire)
    );
    let dropped = ConnectionFailure::Closed(ConnectionClosed::TransportDropped);
    assert_eq!(
        Cause::disconnected(&Disconnect::Lost(dropped.clone())),
        Cause::Connection(dropped)
    );
    assert_eq!(Status::Replied(5).as_ref().map(drop), Status::Replied(()));
}
