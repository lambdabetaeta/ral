// These drive a real `--engine` child, never an in-process
// `engine_session` thread: that faces its process's signals, so a
// same-process engine would race the ambient cancel cells against whatever
// sibling test in this lib binary is mid-run, and core's lock over those
// cells is unreachable from here.
#[cfg(unix)]
mod socket;

/// A refused probe disconnects the engine with the transport's fault, the probe
/// it names included.
#[test]
fn a_rejected_probe_disconnects_with_its_fault() {
    use super::*;
    use ral_core::fact::{Probe, ProbeFailure};

    let probe = Probe::PathBytes("/scratch".into());
    let cause = ProbeFailure::Busy;
    let link = Link::Identity(Arc::new(crate::boot::test_transport()));
    let engine = Engine::new(link, &SessionScope::default()).unwrap();
    let failure = engine
        .read::<()>(&SessionScope::default(), |_| {
            Err(ProbeError::Rejected {
                probe: probe.clone(),
                cause: cause.clone(),
            })
        })
        .unwrap_err();
    let fault = Disconnect::Lost(ConnectionFailure::Faulted(ConnectionFault::ProbeRejected {
        probe,
        cause,
    }));
    assert_eq!(failure, WaitError::Disconnected(fault.clone()));
    assert_eq!(engine.disconnect_cause(), Some(fault));
}

#[test]
fn read_disconnect_and_computation_refusal_keep_the_original_envelope() {
    use super::*;
    use ral_core::fact::ProtocolFailure;
    use ral_core::protocol::Fault;

    let original = Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_context("original attach context")
    .with_hint("first")
    .with_hint("second");
    let fault = Fault::from(original.clone());
    let lost = Disconnect::Refused(fault);
    let link = Link::Identity(Arc::new(crate::boot::test_transport()));
    let engine = Engine::new(link, &SessionScope::default()).unwrap();
    let lost = WaitError::Disconnected(lost);
    assert_eq!(
        engine.read::<()>(&SessionScope::default(), |_| Err(ProbeError::Unanswered(
            lost.clone()
        ))),
        Err(lost.clone())
    );
    assert!(
        engine.disconnect_cause().is_none(),
        "a returned disconnect cause is not replaced by a new terminal fault"
    );
    let error = failure(EngineStep::Attach, lost.into_disconnect());
    assert_eq!(error.reason, original.reason);
    assert_eq!(error.context(), original.context());
    assert_eq!(error.hints(), original.hints());
    engine
        .end(&ral_core::process::SessionScope::default())
        .unwrap();
}
