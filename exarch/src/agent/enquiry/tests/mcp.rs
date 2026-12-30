//! `mcp-list` and `mcp-call` through a real shell, against a stand-in server.

use crate::agent::{Agent, TestLaunch};
use crate::provider::EXECUTOR;
use crate::provider::fixture::Peer;
use ral_core::process::SessionScope;
use std::sync::Arc;

const TOKEN: &str = "secret+token-0123456789";
/// As some servers' JSON spells it.
const ESCAPED: &str = r"secret\u002Btoken-0123456789";

fn standing() -> (Agent, Peer, String) {
    let peer = EXECUTOR.block_on(Peer::start());
    let mut launch = TestLaunch::new("system");
    launch.policy.mcp_token = Arc::new(|_| Ok(Some(TOKEN.into())));
    let address = format!("{}/mcp", peer.url);
    (Agent::for_test_with(launch).unwrap(), peer, address)
}

fn reply(peer: &Peer, result: &str) {
    peer.reply(200, &format!(r#"{{"id":1,"result":{result}}}"#));
}

/// What `mcp-list` asks first.
fn discover(peer: &Peer) {
    reply(peer, r#"{"capabilities":{"tools":{}}}"#);
}

fn offer(peer: &Peer) {
    reply(peer, r#"{"tools":[{"name":"search","inputSchema":{}}]}"#);
}

fn run(agent: &mut Agent, source: &str, timeout_secs: u64) -> String {
    let exchange = SessionScope::default().child();
    agent.ral(&exchange, source, timeout_secs).text
}

fn record(agent: &Agent) -> String {
    let bytes = agent.fleet.launch.run_dir().read(crate::record::RECORD);
    String::from_utf8(bytes.unwrap()).unwrap()
}

/// The program in the help of `verb`, asking the server at `address`.
fn example(verb: &str, address: &str) -> String {
    let mut entries = crate::shell_eval::builtins::harness::HARNESS_BUILTINS.iter();
    let help = entries
        .find(|entry| entry.decl.name == verb)
        .unwrap()
        .decl
        .doc;
    let program: Vec<_> = help
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .collect();
    program
        .join("\n")
        .replace("https://mcp.example.com/mcp", address)
}

#[test]
fn the_helps_examples_run_and_a_call_is_in_the_log_before_it_is_sent() {
    let (mut agent, mut peer, address) = standing();
    discover(&peer);
    offer(&peer);
    let listed = run(&mut agent, &example("mcp-list", &address), 60);
    assert!(listed.contains("search"), "{listed}");
    offer(&peer);
    let source = format!(
        "{}\necho \"got $r[text] $v[n]\"",
        example("mcp-call", &address)
    );
    let log = agent.fleet.launch.run_dir().clone();
    let text = std::thread::scope(|threads| {
        let ran = threads.spawn(|| run(&mut agent, &source, 60));
        for _ in 0..4 {
            EXECUTOR.block_on(peer.request());
        }
        let written = log.read(crate::record::RECORD).unwrap();
        assert!(String::from_utf8_lossy(&written).contains(r#""verb":"mcp_call""#));
        reply(
            &peer,
            r#"{"content":[{"type":"text","text":"found"}],"structuredContent":{"n":7}}"#,
        );
        ran.join().unwrap()
    });
    assert!(text.contains("got found 7"), "{text}");
}

#[test]
fn a_grant_or_a_spawn_that_withholds_the_server_refuses_both_verbs_and_nothing_is_sent() {
    let (mut agent, peer, address) = standing();
    for verb in [
        format!("mcp-list '{address}'"),
        format!("mcp-call '{address}' search [:]"),
    ] {
        for source in [
            format!("grant [deny: [net: [`any]]] {{ {verb} }}"),
            format!("grant [allow: [net: []]] {{ {verb} }}"),
            format!("grant [allow: [net: [`mcp 'https://other.example/mcp']]] {{ {verb} }}"),
            format!("let h = spawn 'aside' {{ {verb} }}\nawait $h"),
        ] {
            let text = run(&mut agent, &source, 60);
            assert!(!text.contains("EXIT: 0"), "{source}: {text}");
        }
    }
    assert_eq!(peer.waiting(), 0);
    discover(&peer);
    offer(&peer);
    let source = format!("grant [allow: [net: [`mcp '{address}']]] {{ mcp-list '{address}' }}");
    let text = run(&mut agent, &source, 60);
    assert!(text.contains("EXIT: 0"), "{text}");
}

#[test]
fn a_call_that_outlasts_the_run_may_have_run_and_one_that_was_not_sent_did_not() {
    let (mut agent, peer, address) = standing();
    offer(&peer);
    let call = format!("mcp-call '{address}' search [:]");
    let late = run(&mut agent, &call, 2);
    assert!(
        late.contains("may have run") && !late.contains("retry"),
        "{late}"
    );
    peer.stay();
    offer(&peer);
    let unknown = run(&mut agent, &format!("mcp-call '{address}' other [:]"), 60);
    assert!(unknown.contains("no tool ran"), "{unknown}");
    assert!(record(&agent).contains("the server has no tool of that name"));
    offer(&peer);
    peer.reply(200, r#"{"error":{"code":-32602,"message":"bad"}}"#);
    let refused = run(&mut agent, &call, 60);
    assert!(
        refused.contains("no tool ran") && !refused.contains("may have"),
        "{refused}"
    );
    assert_eq!(record(&agent).matches(r#""verb":"mcp_call""#).count(), 3);
}

#[test]
fn the_token_is_in_no_line_value_or_failure() {
    let (mut agent, peer, address) = standing();
    let content = format!(r#""content":[{{"type":"text","text":"{ESCAPED}"}}]"#);
    let call = format!("mcp-call '{address}' search [:]");
    offer(&peer);
    reply(
        &peer,
        &format!(r#"{{{content},"structuredContent":"{ESCAPED}"}}"#),
    );
    let answered = run(&mut agent, &call, 60);
    offer(&peer);
    reply(&peer, &format!(r#"{{{content},"isError":true}}"#));
    let failed = run(&mut agent, &call, 60);
    peer.reply(500, TOKEN);
    let refused = run(&mut agent, &call, 60);
    for told in [answered, failed, refused] {
        assert!(
            told.contains("[redacted]") && !told.contains("0123456789"),
            "{told}"
        );
    }
    assert!(!record(&agent).contains("0123456789"));
}

const HAS_EVENTS: &str = r#"{"capabilities":{"extensions":{"io.modelcontextprotocol/events":{}}}}"#;

fn listen(name: &str, address: &str, grant: &str, model: &str) -> String {
    format!(
        "exarch-agents `listen [server: '{address}', event: 'changed', arguments: [repo: 'o/r'], \
         name: '{name}', model: {model}, grant: {grant}, prompt: 'What changed?']"
    )
}

/// A grant that names every subject, the network as given.
fn granted(net: &str) -> String {
    format!(
        "`restrict [allow: [read: [], run: [], net: [{net}], gpu: [], editor: [], shell: [], \
         env: []]]"
    )
}

fn listeners(agent: &Agent) -> usize {
    agent.fleet.unjoined(Some(agent.id())).len()
}

#[test]
fn what_can_be_refused_of_a_listener_is_before_its_server_is_asked() {
    let (mut agent, peer, address) = standing();
    let own = agent.address().name().to_owned();
    let named = granted(&format!("`mcp '{address}'"));
    let listen_to = |name: &str, grant: &str, model: &str| listen(name, &address, grant, model);
    let withheld = listen_to("ear", &named, "`inherit");
    for (source, says) in [
        (
            format!("grant [deny: [net: [`any]]] {{ {withheld} }}"),
            "denied",
        ),
        (
            listen_to("ear", &granted(""), "`inherit"),
            "withholds the server",
        ),
        (listen_to("ear", "`inherit", "`inherit"), "not written out"),
        (
            listen_to("ear", &named.replace("gpu: [], ", ""), "`inherit"),
            "`allow` is silent about gpu",
        ),
        (
            format!(
                "grant [allow: [env: []]] {{ {} }}",
                listen_to(
                    "ear",
                    &named.replace("env: []", "env: ['SECRET']"),
                    "`inherit"
                )
            ),
            "SECRET, which the grants here do not give",
        ),
        (
            listen_to(&own, &named, "`inherit"),
            "already bears the name",
        ),
        (listen_to("ear", &named, "`role 'absent'"), "absent"),
    ] {
        let told = run(&mut agent, &source, 60);
        assert!(told.contains(says), "{source}: {told}");
    }
    let mut spent = TestLaunch::new("system");
    spent.policy.fuel = 0;
    let mut spent = Agent::for_test_with(spent).unwrap();
    let told = run(&mut spent, &listen_to("ear", &named, "`inherit"), 60);
    assert!(told.contains("no spawn fuel"), "{told}");
    assert_eq!((peer.waiting(), listeners(&agent)), (0, 0));
}

#[test]
fn a_listener_is_born_at_the_cursor_its_server_gives_and_not_for_an_event_it_has_not() {
    let (mut agent, peer, address) = standing();
    let grant = granted(&format!("`mcp '{address}'"));
    for (offered, born) in [("other", false), ("changed", true)] {
        reply(&peer, HAS_EVENTS);
        reply(
            &peer,
            &format!(r#"{{"events":[{{"name":"{offered}","inputSchema":{{}}}}]}}"#),
        );
        if born {
            reply(&peer, r#"{"events":[],"cursor":"c0"}"#);
        }
        let told = run(&mut agent, &listen("ear", &address, &grant, "`inherit"), 60);
        assert_eq!(listeners(&agent), usize::from(born), "{told}");
    }
    let ear = agent.fleet.log.named("ear").unwrap();
    let on = ear.inspect(|view| view.listening().cloned()).unwrap();
    assert_eq!(on.unwrap().cursor, "c0");
    assert!(ear.who().listens() && ear.who().fuel == 0);
    assert!(!record(&agent).contains(TOKEN));
}
