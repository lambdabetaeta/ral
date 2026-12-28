use super::Fleet;
use crate::agent::testkit::{TestAgent, helper_of, marshalled_child, test_agent};
use crate::agent::{Agent, TestLaunch};
use crate::bus::IdleLimit;
use crate::bus::Next;
use crate::failure::AgentFailure;
use crate::record::Status;
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::time::Duration;

mod directory;
mod roots;

fn agent(fleet: &Arc<Fleet>, name: &str, parent: Option<&TestAgent>) -> TestAgent {
    match parent {
        Some(parent) => helper_of(fleet, &parent.mailbox, name),
        None => test_agent(fleet, name, None).expect("a fresh name"),
    }
}

#[test]
fn configured_agent_idle_reaches_the_child_mailbox() {
    let mut launch = TestLaunch::new("system");
    launch.policy.agent_idle = IdleLimit::After(Duration::ZERO);
    let parent = Agent::for_test_with(launch).unwrap();
    let mut helper = marshalled_child(&parent, "short-lived", "`inherit");
    let task = helper.take_exchange();
    drop(task.expect("the birth task takes precedence over the idle limit"));
    let reply = Status::Replied(FOValue::Unit);
    helper.mailbox.deliver_report(reply).unwrap();
    assert!(matches!(helper.mailbox.next(), Next::Settled { .. }));
    assert!(
        helper.address().is_live(),
        "settlement does not end the life"
    );
    assert!(matches!(helper.mailbox.next(), Next::Ended));
    assert_eq!(helper.mailbox.home().cause(), Some(CancelCause::TimedOut));
    assert!(parent.address().is_live());
}
