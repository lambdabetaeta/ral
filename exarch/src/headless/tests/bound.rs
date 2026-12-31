//! A Claude's thoughts, before a server that checks them as Anthropic documents:
//! each is signed over the system prompt, the tools, every earlier block and the
//! thought before it, and a request that sends one behind anything else is a 400.
//! Another maker's, which would be a 400 too, is seen by the count of those sent.
//! A call's description says which model was given which id.

use super::provider_stream::{Sse, config, end, event, run_json, start, thinking, tool_block};
use super::*;
use crate::agent::{LaunchEngine, Prompt, testkit::human_child};
use crate::app::{EXARCH, ExarchateLock, Scratch};
use crate::host::Stage;
use crate::provider::{Billing, Prices};
use crate::record::{Memory, SeedKind, recover};
use ral_core::own::OwnDir;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy)]
enum Block {
    Think,
    Search,
    Say(&'static str),
    Call(&'static str),
}
use Block::{Call, Say, Search, Think};

fn hash(value: impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The signed request prefix without thoughts or cache markers.
struct Prefix(Vec<Value>);

impl Prefix {
    fn push(&mut self, role: &str, mut block: Value) {
        if let Some(fields) = block.as_object_mut() {
            fields.remove("cache_control");
        }
        self.0.push(json!([role, block]));
    }

    fn sign(&self, last: Option<&String>) -> String {
        format!(
            "{}/{}",
            hash(Value::from(self.0.clone()).to_string()),
            hash(last)
        )
    }
}

/// Refuse a call or a result as `model`'s service would.
fn check_call(model: &str, block: &Value, seen: &mut HashSet<String>) -> Result<(), String> {
    let claude = model.starts_with("claude");
    if let Some(id) = block["id"].as_str() {
        let fresh = seen.insert(id.into());
        let legal = |b: u8| b.is_ascii_alphanumeric() || b"_-".contains(&b);
        let described = block["input"]["description"].as_str();
        let given = described.and_then(|described| described.split_once(' '));
        if claude && !(fresh && id.bytes().all(legal))
            || given.is_some_and(|(to, given)| to == model && given != id)
        {
            return Err(format!("{model} takes no call under the id {id:?}"));
        }
    }
    match block["tool_use_id"].as_str() {
        Some(id) if claude && !seen.contains(id) => Err(format!("the result {id:?} has no call")),
        _ => Ok(()),
    }
}

/// The prefix `request` ends in and its last thought's signature, or why the
/// request is refused.
fn checked(request: &Value) -> Result<(Prefix, Option<String>), String> {
    let mut prefix = Prefix(vec![request["tools"].clone()]);
    for block in request["system"].as_array().expect("a marked prompt") {
        prefix.push("system", block.clone());
    }
    let model = request["model"].as_str().unwrap();
    let mut seen = HashSet::new();
    let mut last: Option<String> = None;
    for message in request["messages"].as_array().unwrap() {
        let role = message["role"].as_str().unwrap();
        let whole = json!([{"type": "text", "text": message["content"]}]);
        let blocks = message["content"].as_array().or(whole.as_array()).unwrap();
        for block in blocks {
            if block["type"] != "thinking" {
                check_call(model, block, &mut seen)?;
                prefix.push(role, block.clone());
                continue;
            }
            let signature = block["signature"].as_str().unwrap().to_owned();
            let signed = prefix.sign(last.as_ref());
            // The oldest thoughts may be left out, so the first sent has none before it.
            let halves = [&signature, &signed].map(|s| s.split_once('/').unwrap());
            let moved = halves[0].0 != halves[1].0 || last.is_some() && halves[0].1 != halves[1].1;
            // No other maker binds a thought to what came before it.
            if moved && model.starts_with("claude") {
                return Err(format!(
                    "block {} is bound to a different conversation",
                    prefix.0.len()
                ));
            }
            last = Some(signature);
        }
    }
    Ok((prefix, last))
}

fn answer(request: &Value, reply: &[Block]) -> (u16, String) {
    let (mut prefix, mut last) = match checked(request) {
        Ok(checked) => checked,
        Err(why) => {
            let error = json!({"type": "error", "error": {"type": "invalid_request_error", "message": why}});
            return (400, error.to_string());
        }
    };
    let model = request["model"].as_str().unwrap();
    let mut sse = start(true);
    for (index, block) in reply.iter().enumerate() {
        match block {
            Think => {
                let signature = prefix.sign(last.as_ref());
                sse.push_str(&thinking(index, "a thought", &signature));
                last = Some(signature);
            }
            Search => {
                let used = json!({"type": "server_tool_use", "id": "s", "name": "web_search", "input": {}});
                sse.push_str(&event(
                    "content_block_start",
                    &json!({"index": index, "content_block": used}),
                ));
                sse.push_str(&event("content_block_stop", &json!({"index": index})));
                prefix.push("assistant", used);
            }
            Say(text) => {
                let empty = json!({"type": "text", "text": ""});
                let delta = json!({"type": "text_delta", "text": text});
                sse.push_str(&event(
                    "content_block_start",
                    &json!({"index": index, "content_block": empty}),
                ));
                sse.push_str(&event(
                    "content_block_delta",
                    &json!({"index": index, "delta": delta}),
                ));
                sse.push_str(&event("content_block_stop", &json!({"index": index})));
                prefix.push("assistant", json!({"type": "text", "text": text}));
            }
            Call(command) => {
                let id = if model.starts_with("claude") {
                    format!("call-{}", prefix.0.len())
                } else {
                    let made = reply[..index].iter().filter(|b| matches!(b, Call(_)));
                    format!("call#ral#{}", made.count())
                };
                let input = json!({"command": command, "description": format!("{model} {id}")});
                sse.push_str(&tool_block(index, &id, &input.to_string()));
                prefix.push(
                    "assistant",
                    json!({"type": "tool_use", "id": id, "name": "ral", "input": input}),
                );
            }
        }
    }
    let calls = reply.iter().any(|block| matches!(block, Call(_)));
    sse.push_str(&end(if calls { "tool_use" } else { "end_turn" }, true));
    (200, sse)
}

fn claude<const N: usize>(replies: [&'static [Block]; N]) -> Sse {
    let mut replies = replies.into_iter();
    Sse::answering(N, move |request| {
        answer(request, replies.next().expect("a reply for each request"))
    })
}

fn say(agent: &mut Agent, text: &str) {
    let scope = ral_core::process::SessionScope::default().child();
    let said = agent.deliberate_with_prompt(&scope, Prompt::human(text.into()));
    assert!(said.is_ok(), "{text}: {said:?}");
}

/// How many thoughts each request sent.
fn thoughts(requests: &[Value]) -> Vec<usize> {
    let count = |request: &Value| {
        let messages = request["messages"].as_array().unwrap().iter();
        messages
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter(|block| block["type"] == "thinking")
            .count()
    };
    requests.iter().map(count).collect()
}

/// An agent that may search, where its provider offers it.
fn searcher() -> Agent {
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.search = true;
    Agent::for_test_with(launch).unwrap()
}

/// Every request is accepted over gists, a fold, a rewind and switches between
/// providers that offer different tools. A waiting gist keeps every thought, a
/// fold sends none older than itself, and a request sends those written under
/// its own tools.
#[test]
fn a_fold_sends_no_older_thought_and_a_waiting_gist_keeps_them_all() {
    let server = claude([&[Think, Say("so")]; 10]);
    let mut root = searcher();
    let searching = server.provider(Billing::Metered(Prices::Catalog));
    let plain = Arc::new(searching.without_hosted_search());
    set_provider(&mut root, searching.clone());
    say(&mut root, "one");
    say(&mut root, "two");
    root.body.log.gist(&[(1, 2, "one was said")]).unwrap();
    say(&mut root, "three");
    root.body.log.fold(0, None).unwrap();
    say(&mut root, "four");
    say(&mut root, "five");
    root.body.log.rewind(9).unwrap();
    say(&mut root, "five again");
    set_provider(&mut root, plain);
    say(&mut root, "six");
    say(&mut root, "seven");
    set_provider(&mut root, searching);
    say(&mut root, "eight");
    say(&mut root, "nine");

    let requests = server.finish();
    assert_eq!(thoughts(&requests), [0, 1, 2, 0, 1, 1, 0, 1, 2, 3]);
    let offered: Vec<_> = requests
        .iter()
        .map(|request| request["tools"].as_array().unwrap().len())
        .collect();
    assert_eq!(
        offered[6],
        offered[5] - 1,
        "the search tool went: {offered:?}"
    );
}

#[test]
fn a_gist_of_the_long_call_just_made_keeps_the_thoughts_and_the_beginning_before_it() {
    let long = format!("echo '{}'", "x".repeat(8_000)).leak();
    let server = claude([
        &[Think, Call("echo one")],
        Box::leak(Box::new([Think, Call(long)])),
        &[
            Think,
            Call("exarch-context `gist $[[[from: 3, to: 3, text: 'long']]]"),
        ],
        &[Think, Call("echo four")],
        &[Think, Say("done")],
    ]);
    let mut root = testkit::trunk(false);
    set_provider(
        &mut root,
        server.provider(Billing::Metered(Prices::Catalog)),
    );
    say(&mut root, "work");
    let requests = server.finish();
    assert_eq!(thoughts(&requests), [0, 1, 2, 1, 2]);
    let [second, fourth] = [1, 3].map(|i| checked(&requests[i]).expect("accepted").0.0);
    assert!(fourth.starts_with(&second), "{}", requests[3]["messages"]);
}

#[test]
fn a_branch_sends_only_the_thoughts_it_had_itself() {
    let server = claude([
        &[Think, Say("one")],
        &[Think, Say("two")],
        &[Think, Say("three")],
    ]);
    let mut root = Agent::for_test("You are '@@EXARCH_AGENT_NAME@@'.").unwrap();
    set_provider(
        &mut root,
        server.provider(Billing::Metered(Prices::Catalog)),
    );
    say(&mut root, "one");
    let mut child = human_child(&mut root, Memory::Mnemon, Some("branch".into())).unwrap();
    set_provider(&mut child, root.body.client.clone());
    say(&mut child, "two");
    say(&mut child, "three");
    assert_eq!(thoughts(&server.finish()), [0, 0, 1]);
}

#[test]
fn a_thought_is_sent_to_who_can_read_it() {
    const CALLS: &[Block] = &[Think, Call("echo 1"), Call("echo 2")];
    const ENDS: &[Block] = &[Say("so")];
    // The key, the model, whether the search is offered, and the thoughts sent
    // with the row's first request; its second has the row's own besides.
    let rows = [
        (0, "glm-6", true, 0),
        (0, "claude-opus-5-6", true, 0),
        (1, "claude-sonnet-5-6", true, 1),
        (0, "glm-6", true, 1),
        (0, "glm-6-air", true, 0),
        (1, "glm-6", true, 0),
        (1, "claude-opus-5-6", true, 2),
        // Other tools, and the first ones again.
        (1, "claude-opus-5-6", false, 0),
        (1, "claude-opus-5-6", true, 3),
        // A glm again, whose thoughts no tools bind.
        (0, "glm-6", false, 2),
    ];
    let server = claude::<20>(std::array::from_fn(|i| [CALLS, ENDS][i % 2]));
    let mut root = searcher();
    let keys = [(); 2].map(|()| server.provider(Billing::Metered(Prices::Catalog)));
    for (key, model, searches, _) in rows {
        let provider = keys[key].of_model(model);
        let provider = if searches {
            provider
        } else {
            provider.without_hosted_search()
        };
        set_provider(&mut root, Arc::new(provider));
        say(&mut root, model);
    }
    let sent: Vec<_> = rows.iter().flat_map(|&(.., n)| [n, n + 1]).collect();
    assert_eq!(thoughts(&server.finish()), sent);
}

#[test]
fn a_thought_that_followed_another_block_is_not_sent_back() {
    for between in [Search, Say("so")] {
        let reply: &'static [Block] = Box::leak(Box::new([Think, between, Think, Call("echo hi")]));
        let server = claude([reply, &[Think, Say("one")], &[Think, Say("two")]]);
        let mut root = testkit::trunk(false);
        set_provider(
            &mut root,
            server.provider(Billing::Metered(Prices::Catalog)),
        );
        say(&mut root, "one");
        say(&mut root, "two");
        assert_eq!(thoughts(&server.finish()), [0, 1, 2]);
    }
}

#[test]
fn a_fresh_exarchate_sends_when_it_began_then_the_prompt_both_marked() {
    let server = claude([&[Say("so")]]);
    let mut root = testkit::trunk(false);
    set_provider(
        &mut root,
        server.provider(Billing::Metered(Prices::Catalog)),
    );
    say(&mut root, "one");
    let requests = server.finish();
    let messages = requests[0]["messages"].as_array().unwrap().iter();
    let blocks: Vec<_> = messages
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .collect();
    let [began, prompt] = blocks.as_slice() else {
        panic!("two marked blocks: {}", requests[0]["messages"]);
    };
    let text = began["text"].as_str().unwrap();
    assert!(text.contains("This agent began at "), "{text}");
    assert_eq!(prompt["text"], "one");
    for block in [began, prompt] {
        let mark = json!({"type": "ephemeral", "ttl": "1h"});
        assert_eq!(
            block["cache_control"], mark,
            "a conversing agent asks for the hour"
        );
    }
    assert!(testkit::chat_trunk().rendered_messages().is_empty());
}

#[test]
fn a_resume_under_the_same_prompt_keeps_the_thoughts() {
    const REPLY: &[Block] = &[Think, Call("exarch-agents `reply 'safe'")];
    let server = claude([REPLY, REPLY]);
    let provider = server.provider(Billing::Metered(Prices::Catalog));
    let dir = OwnDir::for_test("kept-thoughts").unwrap();
    let lock = ExarchateLock::try_acquire(&dir).unwrap();
    let scratch = Arc::new(Scratch::start(EXARCH, &dir, lock).unwrap());
    let (host, staged) = Host::start(
        config(&dir),
        "system".into(),
        LaunchEngine::for_test(scratch.clone()),
        provider.clone(),
        ral_core::protocol::RecordedGrants::default(),
        Some(Stage::Prompt("finish".into())),
    )
    .unwrap();
    run_json(&host, staged[0].1);
    assert_eq!(host.end(), [] as [String; 0]);
    drop(scratch);

    let (lock, mut tree) = crate::exarchates::locked_scan(&dir, std::time::Instant::now())
        .unwrap()
        .unwrap();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: true,
        seed: Some((SeedKind::Prompt, "again".into())),
        resume_on_reset: false,
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(Scratch::resumed(EXARCH, &dir, lock).unwrap());
    let (host, staged) = Host::resume(
        config(&dir),
        "system".into(),
        LaunchEngine::for_test(scratch),
        Some(&provider),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let told = run_json(&host, staged[0].1);
    assert_eq!(told["num_turns"], 1, "only what came since the resume");
    assert_eq!(host.end(), [] as [String; 0]);
    let requests = server.finish();
    assert_eq!(thoughts(&requests), [0, 1]);
    let mark = &requests[1]["system"][0]["cache_control"];
    assert_eq!(*mark, json!({"type": "ephemeral"}), "a returning agent");
}
