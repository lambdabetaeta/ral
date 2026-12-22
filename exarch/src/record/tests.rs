use super::*;
use ral_core::carrier::Disconnect;
use ral_core::data::json::JsonFormat;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolFailure, Reason};
use ral_core::own::OwnDir;
use ral_core::protocol::WireError;
use std::io::{self, Write as _};

/// The pending post of `state` whose sender `wanted` accepts.
pub(super) fn pending_post(state: &ControlState, wanted: impl Fn(&Sender) -> bool) -> PostId {
    state
        .mail()
        .pending()
        .find(|(_, post)| wanted(&post.sender))
        .map(|(id, _)| id)
        .expect("the fixture holds such a post")
}

impl AgentLog {
    /// An opening that imports `note`, over the control state a scan of the run gives.
    pub(crate) fn import_note(
        &mut self,
        note: genai::chat::ChatMessage,
    ) -> Result<(), Unavailable> {
        let id = self.id();
        let dir = self.context().run_dir();
        let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), dir).unwrap();
        let held = [(id, &mut tree.agents.get_mut(&id).unwrap().control)];
        let run = self.seam().run().clone();
        drop(run.decide_by(
            id,
            |pre| pre.open(id, None, note, Vec::new(), None),
            held,
            Some(self.context_mut()),
            None,
        )?);
        Ok(())
    }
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
    let sealed = format!(
        "{{\"sum\":\"{}\",\"commit\":{body}}}\n",
        Sum::of(body.as_bytes())
    );
    dir.append(RECORD)
        .unwrap()
        .write_all(sealed.as_bytes())
        .unwrap();
    image.extend_from_slice(sealed.as_bytes());
    (image, number)
}

pub(super) fn assert_sealed_refusal(dir: &OwnDir, stamp: u64, line: &Line, reason: &str) {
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
    assert!(dir.try_stat("record.jsonl.crash").unwrap().is_none());
}

/// The converse: a sealed line the state allows is accepted.
pub(super) fn assert_sealed_acceptance(dir: &OwnDir, stamp: u64, line: &Line) {
    let (image, number) = append_sealed(dir, stamp, line);
    let tree = recover::scan(dir.open_update(RECORD).unwrap(), dir)
        .unwrap_or_else(|error| panic!("an allowed line must be accepted: {error}"));
    assert_eq!(tree.written.commit, number);
    assert_eq!(dir.read(RECORD).unwrap(), image);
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
        let line = commit_line(&Line::Decision(Decision::Pay {
            agent: AgentId::new(0),
            status: status.clone(),
            report: None,
        }));
        let stored: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(stored["commit"]["line"]["act"]["agent"], 0);
        assert!(stored["commit"]["line"]["act"]["status"]["failed"].is_object());
        let (_, back) = parse_line(&line).expect("stored status must unseal");
        let Line::Decision(Decision::Pay { status: back, .. }) = &back else {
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
