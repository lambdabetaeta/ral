use super::{Fleet, Unborn};
use crate::agent::testkit::{TestAgent, TestAgentSpec, helper_of, marshalled_child, test_agent};
use crate::agent::{Agent, TestLaunch};
use crate::bus::Next;
use crate::record::Status;
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::time::Duration;

mod directory;
mod roots;

fn agent(fleet: &Arc<Fleet>, name: &str, parent: Option<&TestAgent>) -> TestAgent {
    match parent {
        Some(parent) => helper_of(fleet, parent, name),
        None => test_agent(fleet, TestAgentSpec::new(name)).expect("a fresh name"),
    }
}

#[test]
fn configured_helper_idle_reaches_the_child_mailbox() {
    let mut launch = TestLaunch::new("system");
    launch.policy.helper_idle = Duration::ZERO;
    let parent = Agent::for_test_with(launch).unwrap();
    let mut helper = marshalled_child(&parent, "short-lived", "`inherit");
    let task = helper.take_exchange();
    drop(task.expect("the birth task takes precedence over the idle limit"));
    let reply = Status::Replied(FOValue::Unit);
    helper.address().deliver_report(reply).unwrap();
    assert!(matches!(helper.mailbox.next(false), Next::Settled { .. }));
    assert!(
        helper.address().is_live(),
        "settlement does not end the life"
    );
    assert!(matches!(helper.mailbox.next(false), Next::Ended));
    assert_eq!(helper.mailbox.home().cause(), Some(CancelCause::TimedOut));
    assert!(parent.address().is_live());
}
