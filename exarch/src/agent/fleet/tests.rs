use super::{Fleet, Unborn};
use crate::agent::testkit::{TestAgent, TestAgentSpec, marshalled_child, single_input, test_agent};
use crate::agent::{Agent, TestLaunch};
use crate::bus::{Input, Next, Then};
use crate::record::Status;
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::time::Duration;

mod directory;
mod roots;

fn agent(fleet: &Arc<Fleet>, name: &str, parent: Option<&TestAgent>) -> TestAgent {
    let spec = parent.map_or_else(
        || TestAgentSpec::new(name),
        |parent| TestAgentSpec::child(name, parent, parent.mailbox.home().child()),
    );
    test_agent(fleet, spec).expect("a fresh directory name")
}

#[test]
fn configured_helper_idle_reaches_the_child_mailbox() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::ZERO;
    let parent = Agent::for_test_with(launch).unwrap();
    assert_eq!(parent.fleet.launch.policy.helper_idle, Duration::ZERO);
    let mut helper = marshalled_child(&parent, "short-lived", "`inherit");
    let registry = &parent.fleet.registry;
    let Next::Take { mut hand, exchange } = helper.mailbox.next_with(false, |id| registry.get(id))
    else {
        panic!("the birth task takes precedence over the idle limit");
    };
    let (_, unit) = hand.take(Then::Job, vec![]).unwrap().unwrap();
    assert!(matches!(single_input(unit), Input::Task(_)));
    assert!(!exchange.is_cancelled());
    drop(hand);
    helper
        .address()
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(matches!(
        helper.mailbox.next_with(false, |id| registry.get(id)),
        Next::Settled { .. }
    ));
    assert!(
        helper.address().is_live(),
        "settlement does not end the life"
    );
    assert!(matches!(
        helper.mailbox.next_with(false, |id| registry.get(id)),
        Next::Ended
    ));
    assert_eq!(helper.mailbox.home().cause(), Some(CancelCause::TimedOut));
    assert!(parent.address().is_live());
    assert!(parent.fleet.registry.resolve("short-lived").is_none());
    assert!(matches!(
        parent.fleet.registry.name("short-lived"),
        Err(Unborn::NameTaken(_))
    ));
    drop(helper);
    assert!(parent.fleet.registry.name("short-lived").is_ok());
}
