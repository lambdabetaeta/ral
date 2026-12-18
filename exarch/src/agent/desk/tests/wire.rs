//! The desk's wire arm: `` `start `` making an engine through a fake factory
//! and a re-exec'd `--engine` child standing in for the guest daemon's
//! spawn, the same vehicle the wire engine's own tests use, since a genuine
//! vsock factory only means anything inside a real guest.

use super::*;
use crate::test_helper::{FakeFactory, Guest};

fn with_wire_desk<R>(
    factory: Arc<FakeFactory>,
    f: impl FnOnce(ExarchDesk, Arc<Fleet>, TestAgent) -> R,
) -> R {
    with_fleet_desk(
        3,
        crate::agent::fleet::Launch {
            location: crate::agent::location::Location::Wire {
                spec: crate::boot::test_attach().0,
                factory,
            },
            ..crate::agent::fleet::Launch::for_test()
        },
        f,
    )
}

/// The marshalled parent, carrying `PARENT_MARK=1`.
fn parent_bytes() -> Marshalled {
    let mut shell = crate::boot::test_shell();
    shell.set_env_var("PARENT_MARK", "1").unwrap();
    shell
        .marshal(&ral_core::SpawnGrant::Inherit)
        .expect("a test parent marshals")
}

/// An engine that died at birth leaves the host a connection and no child,
/// and it must say so rather than register one.
#[test]
fn wire_spawn_refuses_when_the_engine_closes_before_attaching() {
    let factory = FakeFactory::new(Guest::Closes);
    with_wire_desk(factory.clone(), |desk, _fleet, _agent| {
        let err = desk
            .ask(start_req(parent_bytes(), "go", "unattached"))
            .expect_err("an engine that never attached must be refused");
        let Reason::Host(host) = &err.reason else {
            panic!("expected host refusal, got {:?}", err.reason);
        };
        assert_eq!(host.host(), "exarch");
        assert!(
            host.message()
                .starts_with("engine: could not attach the helper engine: "),
            "got: {}",
            host.message()
        );
        assert!(host.advice().is_empty(), "got: {:?}", host.advice());
        assert_eq!(
            factory.reaped(),
            1,
            "an engine that closed before attaching is reaped immediately"
        );
        assert_eq!(
            summary(&desk.call.handle, &desk.call.fleet).live,
            0,
            "an engine that never attached names no child on the roster"
        );
    });
}

/// A factory that cannot make an engine is refused with a sentence naming
/// the factory's reason.
#[test]
fn wire_spawn_refuses_naming_the_factory_when_it_refuses() {
    let factory = FakeFactory::new(Guest::Refuses(crate::failure::LocationError::Dial(
        crate::failure::EngineFactoryFailure::Io(ral_core::io::failure(&std::io::Error::from(
            std::io::ErrorKind::ConnectionReset,
        ))),
    )));
    with_wire_desk(factory, |desk, _fleet, _agent| {
        let err = desk
            .ask(start_req(parent_bytes(), "go", "never-made"))
            .expect_err("a refused factory must be refused");
        assert_eq!(
            err.reason,
            Reason::host(&ExarchFailure::Engine(
                crate::failure::EngineFailure::Helper {
                    step: crate::failure::EngineStep::Factory,
                    cause: crate::failure::EngineCause::Location(
                        crate::failure::LocationError::Dial(
                            crate::failure::EngineFactoryFailure::Io(ral_core::io::failure(
                                &std::io::Error::from(std::io::ErrorKind::ConnectionReset)
                            ))
                        )
                    ),
                }
            ))
        );
    });
}

/// The parent crosses the host unread; the child attaches before the desk answers.
#[test]
fn a_marshalled_parent_reaches_the_child_engine() {
    let factory = FakeFactory::new(Guest::Spawns);
    with_wire_desk(factory.clone(), |desk, _fleet, _agent| {
        let parent = parent_bytes();
        let child = desk
            .call
            .fleet
            .launch
            .location
            .make(ral_core::protocol::Origin::Child(parent.clone()))
            .expect("a marshalled parent makes a child engine")
            .into_installed();
        assert_eq!(
            child
                .read(|t| t.env_var("PARENT_MARK"))
                .expect("the child engine answers a probe"),
            Some("1".to_string()),
            "the parent's env var reached the child through marshalling"
        );
        child.end().expect("the probed engine ends cleanly");
        drop(child);

        desk.ask(start_req(parent, "go", "marshalled-child"))
            .expect("a marshalled start makes and rosters a child engine");
        assert_eq!(factory.dialled(), 2);
        desk.agent_dismiss("marshalled-child")
            .expect("the marshalled child is dismissed");
    });
}
