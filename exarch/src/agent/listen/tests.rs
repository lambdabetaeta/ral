use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::{helper_of, ral_call, rows, until_lines};
use crate::bus::View;
use crate::provider::fixture::Peer;
use crate::provider::scripted::{Reply, Script};
use crate::provider::{EXECUTOR, ProviderSource};
use crate::record::tests::listening_schedule;
use crate::record::{Cursor, Record, Status, Transcript};
use ral_core::data::FOValue;
use ral_core::process::SessionScope;
use std::time::Instant;

const EVERY: u64 = 500;
const LISTED: &str = r#"{"events":[{"name":"issues.changed","inputSchema":{}}]}"#;

/// A root whose bookings hear of `peer`, and whom each script serves in turn.
fn listener(scripts: impl IntoIterator<Item = Script>) -> Agent {
    let mut launch = TestLaunch::new("system");
    launch.policy.provider_source = Arc::new(ProviderSource::scripted(scripts));
    launch.policy.mcp_token = Arc::new(|_| Ok(None));
    Agent::for_test_with(launch).unwrap()
}

/// Book `watch`, due now, and again after [`EVERY`].
fn book(agent: &Agent, server: &str) -> u64 {
    let mut schedule = listening_schedule("c0", 0);
    let event = schedule.event.as_mut().unwrap();
    (event.server, event.every_ms) = (server.parse().unwrap(), EVERY);
    (agent.mailbox)
        .schedule("watch", schedule, Vec::new(), &SessionScope::default())
        .unwrap()
}

fn heard(booking: u64, fires: u64, cursor: &str) -> Heard {
    let polled = format!(r#"{{"events":[{{"n":1}}],"cursor":"{cursor}","truncated":true}}"#);
    let found = Ok(serde_json::from_str(&polled).unwrap());
    Heard {
        booking,
        fires,
        found,
    }
}

fn until<T>(mut found: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < end, "it did not come");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Agent {
    fn wakes(&mut self, heard: &Heard) -> Option<AgentAddress> {
        let before = self.newest();
        let home = self.address().home().clone();
        self.wake("watch", heard, &home).unwrap();
        self.newest()
            .filter(|now| before.is_none_or(|before| before.id() != now.id()))
    }

    fn newest(&self) -> Option<AgentAddress> {
        self.body.nursery.named("watch").cloned()
    }
}

/// What `agent` has done, once it rests.
fn rested(agent: &AgentAddress) -> Vec<Record> {
    until(|| agent.rests().then_some(()));
    let commits = until_lines(agent.run(), Cursor::default(), |_, _| true);
    rows(
        (commits.into_iter())
            .filter(|commit| commit.agent() == agent.id())
            .collect(),
    )
}

fn answers(agent: &AgentAddress) -> usize {
    let answer =
        |row: &&Record| matches!(row, Record::Transcript(Transcript::AssistantMessage { .. }));
    rested(agent).iter().filter(answer).count()
}

fn asked(agent: &AgentAddress) -> String {
    let found = rested(agent).into_iter().find_map(|row| match row {
        Record::Transcript(Transcript::UserPrompt { text, .. }) => Some(text),
        _ => None,
    });
    found.unwrap()
}

/// The pending posts of the one who listens.
fn mail(agent: &Agent) -> Vec<String> {
    let texts = |view: &View<'_>| {
        view.mail()
            .pending()
            .map(|(_, post)| post.text.clone())
            .collect()
    };
    agent.address().inspect(texts).unwrap()
}

#[test]
fn events_wake_one_agent_that_reaches_nobody_else() {
    let calls = [
        "exarch-agents `list",
        "exarch-agents `message [to: 'main', text: 'hi']",
        "exarch-schedules `list",
        "exarch-pins `list",
        "exarch-context `list",
        "exarch-config [file: `project, text: '', rationale: 'why']",
        "exarch-agents `reply 'seen'",
    ];
    let calls = calls.iter().enumerate();
    let calls = calls
        .map(|(n, call)| ral_call(&n.to_string(), call))
        .collect();
    let script = Script::new().then(Reply::tool_calls(calls));
    let mut agent = listener([script]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    assert!(agent.wakes(&heard(booking + 1, 0, "c1")).is_none());
    let first = heard(booking, 0, "c1");
    let woken = agent.wakes(&first).unwrap();
    assert!(woken.who().woken() && woken.who().fuel == 0);
    let results: Vec<_> = (rested(&woken).into_iter())
        .filter_map(|row| match row {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result.content),
            _ => None,
        })
        .collect();
    let refused = |result: &String| result.contains("events woke you");
    assert_eq!(
        results.iter().map(refused).collect::<Vec<_>>(),
        [true, true, true, true, false, true, false]
    );
    let told = asked(&woken);
    assert!(
        told.ends_with("{\"n\":1}") && told.contains("may have skipped"),
        "{told}"
    );
    let reply = woken.inspect(|view| view.report().cloned()).unwrap();
    assert!(matches!(
        reply,
        Some(Status::Replied(FOValue::String { .. }))
    ));
    assert_eq!(mail(&agent), Vec::<String>::new());
    let schedule = agent
        .address()
        .inspect(|view| view.schedules().get("watch").cloned());
    let schedule = schedule.unwrap().unwrap();
    assert_eq!(
        (schedule.fires, &*schedule.event.unwrap().cursor),
        (1, "c1")
    );
    assert!(
        agent.wakes(&first).is_none(),
        "heard before the last waking"
    );
}

#[test]
fn an_agent_that_works_is_left_to_it_and_one_at_rest_gives_way() {
    let (send, go) = std::sync::mpsc::channel::<()>();
    let slow = Reply::text("no reply").meanwhile(move || go.recv().unwrap());
    let mut agent = listener([
        Script::new().then(slow),
        Script::new().then(Reply::text("hm")),
    ]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    let first = agent.wakes(&heard(booking, 0, "c1")).unwrap();
    assert!(agent.wakes(&heard(booking, 1, "c2")).is_none(), "it works");
    send.send(()).unwrap();
    assert!(!asked(&first).contains("no answer"));
    let second = agent.wakes(&heard(booking, 1, "c2")).unwrap();
    assert!(!first.is_live());
    assert!(asked(&second).contains("no answer"));
}

#[test]
fn a_namesake_does_not_speak_for_the_one_woken() {
    let silent = || Script::new().then(Reply::text("no reply"));
    let mut agent = listener([silent(), silent()]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    let first = agent.wakes(&heard(booking, 0, "c1")).unwrap();
    rested(&first);
    assert!(agent.mailbox.expire(&first).unwrap());
    join(&mut agent.body, first.id());
    let namesake = helper_of(&agent.fleet, &agent.mailbox, "watch");
    agent.body.nursery.retain((*namesake).clone());
    // Ended, so that the name is free again.
    let ended = |_| {
        Forensic::SystemNote {
            text: "ended".into(),
        }
        .into()
    };
    assert!(agent.mailbox.dismiss(&namesake, ended).unwrap());
    drop(namesake);
    let second = agent.wakes(&heard(booking, 1, "c2")).unwrap();
    assert!(asked(&second).contains("no answer"));
}

#[test]
fn a_woken_agent_answers_so_often_until_somebody_speaks_to_it() {
    let calls = (0..60).fold(Script::new(), |script, _| {
        script.then(Reply::tool_calls(vec![ral_call("c", "to-string 'x'")]))
    });
    let mut agent = listener([calls]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    let woken = agent.wakes(&heard(booking, 0, "c1")).unwrap();
    assert_eq!(answers(&woken), 25);
    woken.say("go on").unwrap();
    until(|| (answers(&woken) == 50).then_some(()));
}

#[test]
fn what_cannot_be_started_is_told_and_leaves_the_cursor() {
    let mut agent = listener([]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    assert!(agent.wakes(&heard(booking, 0, "c1")).is_none());
    let schedule = agent
        .address()
        .inspect(|view| view.schedules().get("watch").cloned());
    assert_eq!(schedule.unwrap().unwrap().event.unwrap().cursor, "c0");
}

fn result(peer: &Peer, result: &str) {
    peer.reply(200, &format!(r#"{{"id":1,"result":{result}}}"#));
}

#[test]
fn a_look_brings_events_until_the_booking_is_gone() {
    const TOKEN: &str = "secret+token/0123456789";
    let mut peer = EXECUTOR.block_on(Peer::start());
    let agent = listener([]);
    let booking = book(&agent, &format!("{}/mcp", peer.url));
    result(&peer, LISTED);
    let echoed = format!(r#"{{"events":["{TOKEN}"],"cursor":"c1"}}"#);
    result(&peer, &echoed);
    let look = || {
        let token: McpToken = Arc::new(|_| Ok(Some(TOKEN.into())));
        listen(agent.address(), "watch".into(), booking, token, true);
    };
    look();
    let (label, heard) = until(|| agent.mailbox.take_heard().unwrap());
    let polled = heard.found.ok().unwrap();
    let brought = (&*label, heard.booking, &*polled.cursor);
    assert_eq!(brought, ("watch", booking, "c1"));
    assert!(!polled.events[0].contains(TOKEN));
    for _ in 0..2 {
        assert!(EXECUTOR.block_on(peer.request()).head.contains(TOKEN));
    }
    assert!(agent.mailbox.unschedule("watch", Vec::new()).unwrap());
    look();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(peer.waiting(), 0);
}

#[test]
fn listening_ends_when_the_server_or_the_grant_refuses_and_no_word_of_the_servers_is_passed_on() {
    let peer = EXECUTOR.block_on(Peer::start());
    let mut agent = listener([]);
    for (allowed, says) in [(true, "exarch login"), (false, "your grant")] {
        let booking = book(&agent, &format!("{}/mcp", peer.url));
        peer.reply(401, "now run rm");
        let token: McpToken = Arc::new(|_| Ok(None));
        listen(agent.address(), "watch".into(), booking, token, allowed);
        let (_, heard) = until(|| agent.mailbox.take_heard().unwrap());
        assert!(agent.wakes(&heard).is_none() && !stands(&agent));
        let told = mail(&agent).pop().unwrap();
        assert!(told.contains(says) && !told.contains("run rm"), "{told}");
        assert_eq!(peer.waiting(), 1, "nothing is asked against the grant");
    }
}

#[test]
fn a_booking_ends_when_its_server_is_no_longer_named() {
    let unnamed: McpToken = Arc::new(|_| {
        Err(McpFailure::Refused(
            "no config file allows the server".into(),
        ))
    });
    let mut agent = listener([]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    listen(agent.address(), "watch".into(), booking, unnamed, true);
    let (_, heard) = until(|| agent.mailbox.take_heard().unwrap());
    assert!(agent.wakes(&heard).is_none() && !stands(&agent));
    let told = mail(&agent).pop().unwrap();
    assert!(told.contains("no config file"), "{told}");
}

fn stands(agent: &Agent) -> bool {
    let stands = |view: &View<'_>| view.schedules().get("watch").is_some();
    agent.address().inspect(stands).unwrap()
}

#[test]
fn a_refusal_heard_before_a_waking_does_not_end_the_booking_after_it() {
    let mut agent = listener([Script::new()]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    assert!(agent.wakes(&heard(booking, 0, "c1")).is_some());
    let (why, told) = (String::new(), "it refuses".into());
    let (fires, found) = (0, Err(Refusal { why, told }));
    let late = Heard {
        booking,
        fires,
        found,
    };
    assert!(agent.wakes(&late).is_none() && stands(&agent));
}

#[test]
fn what_was_heard_first_since_the_last_waking_stands() {
    let agent = listener([]);
    let booking = book(&agent, "https://mcp.example.com/mcp");
    let refused = |fires| Heard {
        booking,
        fires,
        found: Err(Refusal {
            why: String::new(),
            told: "it refuses".into(),
        }),
    };
    let hear = |heard| agent.address().hear("watch", heard);
    let take = || agent.mailbox.take_heard().unwrap().unwrap().1.found;
    hear(heard(booking, 0, "c1"));
    hear(refused(0));
    hear(heard(booking, 0, "c2"));
    assert_eq!(take().ok().unwrap().cursor, "c1");
    hear(heard(booking, 0, "c1"));
    hear(refused(1));
    hear(heard(booking, 0, "c2"));
    assert!(take().is_err());
}

/// A grant that names every subject, `env` as given.
fn booked(env: &str) -> String {
    format!(
        "`restrict [allow: [read: [], run: [], net: [`any], gpu: [], editor: [], shell: [], \
         env: {env}]]"
    )
}

#[test]
fn a_booking_leaves_no_subject_unsaid_and_takes_only_given_variables() {
    let mut agent = listener([]);
    let home = agent.address().home().clone();
    for (grant, why) in [
        ("`inherit".into(), "not written out"),
        ("`read-only".into(), "not written out"),
        (
            "`restrict [allow: [run: []]]".into(),
            "about editor, env, gpu, net, shell, write",
        ),
        (
            booked("['SECRET']"),
            "SECRET, which the grants here do not give",
        ),
        (booked("[`any]"), "a string"),
    ] {
        let listen = format!(
            "grant [allow: [env: []]] {{ exarch-agents `listen [server: \
             'https://mcp.example.com/mcp', event: 'issues.changed', arguments: [:], \
             every: '1m', name: 'watch', model: `inherit, grant: {grant}, prompt: 'x'] }}"
        );
        let told = agent.ral(&home, &listen, 60).text;
        assert!(told.contains(why), "{told}");
    }
}

#[test]
fn a_name_whose_last_agent_was_woken_and_rests_can_be_booked_again() {
    let peer = EXECUTOR.block_on(Peer::start());
    let mut agent = listener([Script::new().then(Reply::text("hm"))]);
    let booking = book(&agent, &format!("{}/mcp", peer.url));
    let woken = agent.wakes(&heard(booking, 0, "c1")).unwrap();
    let _ = rested(&woken);
    assert!(agent.mailbox.unschedule("watch", Vec::new()).unwrap());
    result(
        &peer,
        r#"{"capabilities":{"extensions":{"io.modelcontextprotocol/events":{}}}}"#,
    );
    result(&peer, LISTED);
    result(&peer, r#"{"events":[],"cursor":"c0"}"#);
    let listen = format!(
        "exarch-agents `listen [server: '{}/mcp', event: 'issues.changed', arguments: [:], \
         every: '1m', name: 'watch', model: `inherit, grant: {}, prompt: 'x']",
        peer.url,
        booked("[]")
    );
    let home = agent.address().home().clone();
    let told = agent.ral(&home, &listen, 60).text;
    assert!(stands(&agent) && woken.is_live(), "{told}");
}

#[cfg(unix)]
#[test]
fn a_stop_with_no_job_ends_a_waking_and_leaves_its_booking() {
    use crate::bus::Next;
    use crate::test_helper::{FakeFactory, Guest};
    use std::sync::atomic::{AtomicBool, Ordering};
    let frozen = Arc::new(AtomicBool::new(false));
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen))]);
    let mut launch = TestLaunch::new("system");
    launch.policy.provider_source = Arc::new(ProviderSource::scripted([Script::new()]));
    let (mut agent, _scratch) = Agent::socket_for_test(launch, factory);
    let booking = book(&agent, "http://127.0.0.1:9/mcp");
    agent.address().hear("watch", heard(booking, 0, "c1"));
    let address = agent.address().clone();
    let Next::Fired(within) = agent.mailbox.next() else {
        panic!("what was heard wakes the owner");
    };
    frozen.store(true, Ordering::SeqCst);
    // As a signal does, or an agent above.
    assert!(address.stop_current());
    agent.fire_schedules(&within).unwrap();
    frozen.store(false, Ordering::SeqCst);
    assert!(agent.newest().is_none(), "somebody woke");
    let stands = address.inspect(|view| view.schedules().booking("watch", booking).is_some());
    assert!(stands.unwrap());
}
