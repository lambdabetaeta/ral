use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::{marshalled_child, scripted, set_provider, test_propose, view_text};
use crate::exarchate::commits;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Record, Transcript};
use ral_core::authority::grant::value::{Grant, Item, Side, Target, listed};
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

#[test]
fn a_yes_to_a_program_reaches_a_helper_with_a_narrowing() {
    let tmp = tempfile::tempdir().unwrap();
    let [kept, added] = ["kept", "added"].map(|name| tmp.path().join(name));
    for program in [&kept, &added] {
        std::fs::write(program, "text").unwrap();
    }
    let running = |programs: &[&PathBuf]| {
        stack([layer(Grant {
            allow: Side {
                read: listed([absolute("/nowhere")]),
                run: listed(programs.iter().map(|p| Target::File(absolute(p)))),
                ..Side::default()
            },
            ..Grant::default()
        })])
    };
    let mut root = root();
    root.fleet.renew(running(&[&kept]));
    // The root takes it, so a helper is born under it.
    assert!(view_text(&mut root, &kept).is_ok());
    let helpers = [("helper", ""), ("silent", ", run: []")].map(|(name, run)| {
        let narrowing = format!("`restrict [allow: [read: [`cwd .]{run}]]");
        marshalled_child(&root, name, &narrowing)
    });
    let [mut helper, mut silent] = helpers;
    assert!(view_text(&mut helper, &kept).is_ok());
    assert!(view_text(&mut helper, &added).is_err());
    assert!(view_text(&mut silent, &added).is_err());
    root.fleet.renew(running(&[&kept, &added]));
    let read = view_text(&mut helper, &added);
    assert!(read.is_ok(), "{read:?}");
    assert!(view_text(&mut silent, &added).is_err());
}

#[test]
fn a_helper_is_told_only_of_the_servers_that_its_grant_reaches() {
    let servers = ["https://one.example/mcp", "https://two.example/mcp"];
    let named: std::collections::BTreeSet<Address> = servers.map(|url| url.parse().unwrap()).into();
    let mut launch = TestLaunch::new("system");
    launch.policy.mcp_servers = std::sync::Arc::new(move || named.clone());
    let root = Agent::for_test_with(launch).unwrap();
    let grant = "`restrict [allow: [read: [], write: [], run: [], net: \
                 [`mcp 'https://one.example/mcp'], gpu: [], editor: [], shell: [], env: []]]";
    let helper = marshalled_child(&root, "narrow", grant);
    let prompt = helper.body.log.context().system().to_string();
    assert!(prompt.contains(servers[0]), "{prompt}");
    assert!(!prompt.contains(servers[1]), "{prompt}");
}
