//! Enquiries over a socket: `` `start `` making an engine through a fake factory
//! and a re-exec'd `--engine` child standing in for the guest daemon's
//! spawn, the same vehicle the socket engine's own tests use, since a genuine
//! vsock factory only means anything inside a real guest.

use super::*;
use crate::test_helper::{FakeFactory, Guest};
use ral_core::process::SessionScope;

fn with_socket_enquiries<R>(
    factory: Arc<FakeFactory>,
    f: impl FnOnce(&mut Dispatch<'_>, Arc<Fleet>, &mut AgentMailbox) -> R,
) -> R {
    with_fleet_enquiries(
        3,
        |launch| {
            launch.factory = factory;
        },
        f,
    )
}

/// The marshalled parent, carrying `PARENT_MARK=1`.
fn parent_bytes() -> Marshalled {
    let mut shell = crate::boot::test_shell();
    shell.set_env_var("PARENT_MARK", "1").unwrap();
    shell.marshal(&ral_core::SpawnGrant::Inherit)
}

/// An engine the factory refuses, or that dies at birth, leaves the host its
/// reason and no child.
#[test]
fn socket_spawn_registers_no_child_without_an_attached_engine() {
    use crate::failure::{
        EngineCause, EngineFactoryFailure, EngineFailure, EngineStep, LocationError,
    };
    let refused = || {
        LocationError::Dial(EngineFactoryFailure::Io(ral_core::io::failure(
            &std::io::Error::from(std::io::ErrorKind::ConnectionReset),
        )))
    };
    for (guest, told) in [(Guest::Refuses(refused()), true), (Guest::Closes, false)] {
        with_socket_enquiries(FakeFactory::new([guest]), |enquiries, _, _| {
            let error = enquiries
                .ask(start_req(parent_bytes(), "go", "stillborn"))
                .unwrap_err();
            if told {
                let cause = EngineFailure::Helper {
                    step: EngineStep::Factory,
                    cause: EngineCause::Location(refused()),
                };
                assert_eq!(error.reason, Reason::host(&ExarchFailure::Engine(cause)));
            } else {
                let says = "could not attach the helper engine: ";
                assert!(error.describe().contains(says), "{}", error.describe());
            }
            assert_eq!(
                summary(enquiries.owner.address(), enquiries.fleet).live.0,
                0
            );
        });
    }
}

/// The parent crosses the host unread; the child attaches before the enquiries answers.
#[test]
fn a_marshalled_parent_reaches_the_child_engine() {
    let factory = FakeFactory::new([Guest::Spawns]);
    with_socket_enquiries(factory.clone(), |enquiries, _fleet, _agent| {
        let parent = parent_bytes();
        let child = enquiries
            .fleet
            .launch
            .factory
            .make(
                ral_core::protocol::Origin::Child(parent.clone()),
                &SessionScope::default(),
            )
            .expect("a marshalled parent makes a child engine");
        assert_eq!(
            child
                .read(&SessionScope::default(), |t| t.env_var("PARENT_MARK"))
                .expect("the child engine answers a probe"),
            Some("1".to_string()),
            "the parent's env var reached the child through marshalling"
        );
        (child.end(&ral_core::process::SessionScope::default()))
            .expect("the probed engine ends cleanly");
        drop(child);

        enquiries
            .ask(start_req(parent, "go", "marshalled-child"))
            .expect("a marshalled start makes and rosters a child engine");
        assert_eq!(factory.dialled(), 2);
        let dismissed = AgentsRequest::Dismiss("marshalled-child".into());
        enquiries
            .ask(Request::Agents(dismissed))
            .expect("the marshalled child is dismissed");
    });
}
