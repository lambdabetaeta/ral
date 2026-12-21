use super::*;
use ral_core::carrier::Disconnect;
use ral_core::data::json::JsonFormat;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolFailure, Reason};
use ral_core::own::OwnDir;
use ral_core::protocol::WireError;
use std::io::{self, Write as _};

pub(super) fn assert_sealed_refusal(
    dir: &OwnDir,
    stamp: u64,
    line: &judge::DecisionLine,
    reason: &str,
) {
    let body = json::RawBody::from_records(
        stamp,
        line.iter()
            .flat_map(|(agent, rows)| rows.iter().map(|row| (*agent, row))),
    )
    .unwrap()
    .encode(JsonFormat::Compact);
    let body = std::str::from_utf8(&body).unwrap();
    let mut image = dir.read(RECORD).unwrap();
    let number = image.split_inclusive(|b| *b == b'\n').count() as u64 + 1;
    let sealed = format!(
        "{{\"sum\":\"{}\",\"commit\":{body}}}\n",
        Sum::of(body.as_bytes())
    );
    dir.append(RECORD)
        .unwrap()
        .write_all(sealed.as_bytes())
        .unwrap();
    image.extend_from_slice(sealed.as_bytes());
    let error = recover::scan(dir.open_update(RECORD).unwrap(), dir)
        .err()
        .expect("a sealed non-decision must refuse");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let refusal = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<Refusal>())
        .unwrap_or_else(|| panic!("expected a judgment refusal: {error}"));
    assert_eq!(refusal.line, number);
    assert!(
        refusal.reason.contains(reason),
        "wanted {reason:?}: {refusal}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), image);
    assert!(dir.try_stat("record.jsonl.crash").unwrap().is_none());
}

#[test]
fn status_preserves_refusals_panics_and_provider_stops_without_the_reply_value() {
    let error = ral_core::error::Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_context("helper attachment")
    .with_hint("first")
    .with_hint("second");
    let wire = WireError::from(error.clone());
    assert_eq!(
        Cause::disconnected(&Disconnect::Refused(wire.clone())),
        Cause::Refused(wire.clone())
    );
    for cause in [
        Cause::Refused(wire),
        Cause::Panicked("host panic evidence".into()),
        Cause::NoReply,
        Cause::ProviderStopped(crate::failure::ProviderStop::ContentFilter(
            "policy stop".into(),
        )),
    ] {
        let status: Status<FOValue> = Status::Failed(cause.clone());
        assert_eq!(status.as_ref().map(drop), Status::Failed(cause));
        let line = commit_line(&[Record::Control(Control::Status {
            status: status.clone(),
        })]);
        let stored: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(stored["commit"]["records"][0]["agent"], 0);
        assert!(
            stored["commit"]["records"][0]["record"]["Control"]["status"]["status"]["failed"]
                .is_object()
        );
        let (_, records) = parse_line(&line).expect("stored status must unseal");
        let [Record::Control(Control::Status { status: back })] = records.as_slice() else {
            panic!("stored status");
        };
        assert_eq!(back, &status);
        if let Status::Failed(Cause::Refused(wire)) = back {
            let restored = wire.clone().into_error();
            assert_eq!(restored.reason, error.reason);
            assert_eq!(restored.context(), error.context());
            assert_eq!(restored.hints(), error.hints());
        }
    }
    let disconnected = ConnectionFailure::Closed(ConnectionClosed::TransportDropped);
    assert_eq!(
        Cause::disconnected(&Disconnect::Lost(disconnected.clone())),
        Cause::Connection(disconnected)
    );
    assert_eq!(Status::Replied(5).as_ref().map(drop), Status::Replied(()));
    assert_eq!(Status::<FOValue>::Stopped.map(drop), Status::Stopped);
}
