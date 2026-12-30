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

#[test]
fn a_worker_asks_for_the_agents_and_not_for_what_is_the_runs() {
    use crate::agent::testkit::records_after;
    use crate::provider::scripted::Script;
    use crate::record::{Control, Cursor, Record};
    use ral_core::process::SessionScope;
    let mut launch = crate::agent::TestLaunch::new("system");
    // The first is for the `mnemon that is refused then.
    let helpers = crate::provider::ProviderSource::scripted([Script::new(), Script::new()]);
    launch.policy.provider_source = helpers.into();
    let mut agent = crate::agent::Agent::for_test_with(launch).unwrap();
    let mut eval = |source: &str| {
        let source = format!("await !{{spawn \"ask\" {{ {source} }}}}");
        agent
            .ral(&SessionScope::default().child(), &source, 60)
            .text
    };
    let listed = eval("exarch-agents `list");
    assert!(listed.contains("EXIT: 0"), "{listed}");
    let start = "exarch-agents `start [prompt: 'x', name: 'g', grant: `inherit, model: `inherit, \
                 type: `";
    for source in [
        &format!("{start}mnemon]"),
        "exarch-pins `set [key: 'k', body: `text [spans: []]]",
        "exarch-agents `reply 'x'",
        "exarch-agents `listen [server: 'https://a/mcp', event: 'e', arguments: [:], name: 'n', \
         model: `inherit, grant: `restrict [allow: [read: [], write: [], run: [], \
         net: [`mcp 'https://a/mcp'], gpu: [], editor: [], shell: [], env: []]], prompt: 'x']",
    ] {
        let told = eval(source);
        assert!(
            told.contains("this host answers no enquiries"),
            "{source}: {told}"
        );
    }
    let told = eval(&format!(
        "grant [deny: [net: [`any]]] {{ {start}amnemon] }}"
    ));
    assert!(told.contains("EXIT: 0"), "{told}");
    let rows = records_after(&agent.fleet.log, Cursor::default());
    assert!(rows.iter().any(
        |row| matches!(row, Record::Control(Control::SessionStarted { started, .. })
        if started.name == "g" && !started.grants.is_empty())
    ));
}
