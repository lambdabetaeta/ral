use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::{marshalled_child, scripted, set_provider, test_propose, view_text};
use crate::bus::commits;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Record, Transcript};
use ral_core::authority::grant::value::{Grant, Item, Side, listed};
use ral_core::test_helper::{absolute, layer, stack};
use std::path::PathBuf;

/// A file, and a ceiling that denies reading it.
fn secret() -> (tempfile::TempDir, PathBuf, GrantStack) {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("secret");
    std::fs::write(&file, "text").unwrap();
    let denying = stack([layer(Grant {
        deny: Side {
            read: listed([absolute(&file)]),
            ..Side::default()
        },
        ..Grant::default()
    })]);
    (tmp, file, denying)
}

fn root() -> Agent {
    let mut launch = TestLaunch::new(crate::prompt::GRANT_PLACEHOLDER);
    launch.policy.propose = Some(test_propose());
    launch.policy.returns = false;
    Agent::for_test_with(launch).unwrap()
}

fn exchange(agent: &mut Agent) {
    let script = Script::new().then(Reply::text("ok"));
    set_provider(agent, scripted("test-model", script));
    let scope = agent.mailbox.home().child();
    let prompt = crate::agent::Prompt::human("go".into());
    agent.deliberate_with_prompt(&scope, prompt).unwrap();
}

/// How often `agent` was told of a new grant.
fn grants_told(agent: &Agent) -> usize {
    (commits(agent.emitter()).into_iter())
        .flat_map(crate::record::Commit::into_records)
        .filter(|record| {
            matches!(record.value(), Record::Transcript(Transcript::Briefed { text })
                if text.contains("changed a config file"))
        })
        .count()
}

#[test]
fn a_renewed_grant_holds_for_the_root_and_below_a_helpers_narrowing() {
    let (_tmp, file, denying) = secret();
    let mut root = root();
    let mut helper = marshalled_child(&root, "helper", "`restrict [allow: [shell: []]]");
    assert!(view_text(&mut root, &file).is_ok());
    assert!(view_text(&mut helper, &file).is_ok());
    root.fleet.renew(denying);
    assert!(view_text(&mut root, &file).is_err());
    assert!(view_text(&mut helper, &file).is_err());
    let scope = helper.mailbox.home().child();
    let narrowed = helper.ral(&scope, "cd .", 5);
    assert!(narrowed.failed, "{}", narrowed.text);
}

#[test]
fn a_new_grant_is_told_once_and_again_after_a_rewind_and_not_to_one_born_after() {
    let (_tmp, _, denying) = secret();
    let mut root = root();
    exchange(&mut root);
    assert_eq!(grants_told(&root), 0);
    root.fleet.renew(denying);
    exchange(&mut root);
    exchange(&mut root);
    assert_eq!(grants_told(&root), 1);
    root.body.log.rewind(1).unwrap();
    exchange(&mut root);
    assert_eq!(grants_told(&root), 2);
    let later = marshalled_child(&root, "later", "`inherit");
    assert!(later.new_grant().is_none());
    // The prompt lists this one, as after a resume; the last word told does not.
    root.fleet.renew(GrantStack::default());
    exchange(&mut root);
    exchange(&mut root);
    assert_eq!(grants_told(&root), 3);
}

#[test]
fn hosted_search_follows_a_renewed_grant() {
    let mut root = root();
    let offline = stack([layer(Grant {
        deny: Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        },
        ..Grant::default()
    })]);
    for (ceiling, searches) in [(offline, false), (GrantStack::default(), true)] {
        root.fleet.renew(ceiling);
        root.take_grant().unwrap();
        assert_eq!(root.may_search(), searches);
    }
}
