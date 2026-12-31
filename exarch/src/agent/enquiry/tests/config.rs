//! `exarch-config`.

use super::*;
use crate::agent::testkit::{marshalled_child, test_propose};

fn ask(agent: &mut Agent, text: &str) -> (bool, String) {
    let call = format!("exarch-config [file: `project, text: '{text}', rationale: 'why']");
    let scope = agent.mailbox.home().child();
    let ran = agent.ral(&scope, &call, 5);
    (ran.failed, ran.text)
}

#[test]
fn a_root_alone_asks_and_its_second_proposal_takes_the_firsts_place() {
    let mut launch = TestLaunch::new("system");
    launch.policy.propose = Some(test_propose());
    let mut root = Agent::for_test_with(launch).unwrap();
    for text in ["one", "two"] {
        let (failed, said) = ask(&mut root, text);
        assert!(!failed, "{said}");
        let (_, asked) = root.fleet.exarchate.proposal(root.id()).unwrap();
        assert_eq!((&*asked.text, &*asked.rationale), (text, "why"));
    }
    let mut helper = marshalled_child(&root, "helper", "`inherit");
    let (failed, said) = ask(&mut helper, "three");
    assert!(failed && said.contains("tell your parent"), "{said}");
    let mut alone = Agent::for_test("system").unwrap();
    let (failed, said) = ask(&mut alone, "four");
    assert!(failed && said.contains("nobody can be asked"), "{said}");
}
