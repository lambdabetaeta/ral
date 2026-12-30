use super::Fleet;
use crate::agent::testkit::{TestAgent, helper_of, test_agent};
use crate::agent::{Agent, TestLaunch};
use crate::failure::AgentFailure;
use std::sync::Arc;
use std::time::Duration;

mod children;
mod directory;
mod roots;

fn agent(fleet: &Arc<Fleet>, name: &str, parent: Option<&TestAgent>) -> TestAgent {
    match parent {
        Some(parent) => helper_of(fleet, &parent.mailbox, name),
        None => test_agent(fleet, name, None).expect("a fresh name"),
    }
}
