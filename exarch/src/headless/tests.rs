use super::*;
use crate::agent::Agent;
use crate::agent::testkit::{self, ral_call, scripted, set_provider};
use crate::card::Card;
use crate::host::Host;
use crate::policy::Sandbox;
use crate::provider::Provider;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Commit, Forensic, NonEmpty, Transcript, Unavailable, ViewEvent};
use ral_core::data::FOValue;
use std::sync::Arc;
use std::time::Duration;

mod bound;
mod host;
mod late_failure;
mod provider_stream;

const WAIT: Duration = Duration::from_secs(5);
const ROOT: AgentId = AgentId::new(1);
const HELPER: AgentId = AgentId::new(2);
const UNCERTIFIED: &str = "the reply was recorded but could not be certified: ";

fn frontend_root(script: Script, returns: bool) -> Agent {
    let mut root = testkit::trunk(returns);
    set_provider(&mut root, scripted("test-model", script));
    root
}

fn frontend_host(script: Script, returns: bool) -> Host {
    testkit::host(frontend_root(script, returns))
}

fn reply_script(value: &str) -> Script {
    Script::new().then(Reply::tool_calls(vec![ral_call(
        "reply",
        &format!("exarch-agents `reply {value}"),
    )]))
}

fn no_reply_script() -> Script {
    (0..4).fold(Script::new(), |script, _| {
        script.then(Reply::text("prose, but never a reply"))
    })
}

fn stage(root: &Agent, prompt: &str) -> PostId {
    root.address()
        .stage_for_test(crate::record::SeedKind::Prompt, prompt.into())
        .unwrap()
}

struct Shown {
    verdict: Result<(), String>,
    out: String,
    err: String,
}

/// Attend `seed` through `feed` until the frontend is done.
fn attend(host: &Host, feed: &BusReceiver, seed: PostId, format: OutputFormat) -> Shown {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let verdict = Headless::new(host.children()[0], &mut out, &mut err, false).run(
        &host.directory(),
        feed,
        &SessionInfo {
            system_size: 0,
            system_files: &[],
            sandbox: &Sandbox::for_test("dangerous"),
            folder: host.run_dir().path(),
            at: None,
        },
        Some(Provider::scripted("test-model", Script::new()).selected()),
        host.run_dir(),
        seed,
        format,
    );
    Shown {
        verdict,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn run_frontend(host: &Host, seed: PostId, format: OutputFormat) -> Shown {
    attend(host, host.feed(), seed, format)
}

fn receive_until(host: &Host, mut done: impl FnMut(&Signal) -> bool) -> Vec<Signal> {
    let deadline = Instant::now() + WAIT;
    let mut signals = Vec::new();
    loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("host must publish the expected signal before the deadline");
        let finished = done(&signal);
        signals.push(signal);
        if finished {
            return signals;
        }
    }
}

fn has_fact(signal: &Signal, id: AgentId, predicate: impl Fn(&Record) -> bool) -> bool {
    matches!(signal, Signal::Commit(commits) if commits.iter().any(|commit|
        commit.agent() == id && commit.records().iter().any(|rec| predicate(rec.value()))))
}

fn wait_settled(host: &Host) -> Vec<Signal> {
    let root = host.children()[0];
    receive_until(host, |signal| {
        has_fact(signal, root, |record| {
            matches!(record, Record::Control(Control::JobSettled { .. }))
        })
    })
}

fn fact_signal(id: AgentId, number: u64, record: Record) -> Signal {
    Signal::Commit(NonEmpty::one(Commit::placeholder(
        id,
        number,
        NonEmpty::one(record),
    )))
}

fn status_signal(id: AgentId, number: u64, status: Status<FOValue>) -> Signal {
    fact_signal(id, number, Record::Control(Control::Status { status }))
}

fn seed_post(root: AgentId) -> PostId {
    PostId::of(&Commit::placeholder(
        root,
        2,
        NonEmpty::one(Record::Control(Control::Posted(crate::record::Post {
            sender: crate::record::Sender::Seed(crate::record::SeedKind::Prompt),
            text: "work".into(),
        }))),
    ))
}

fn track_seed(h: &mut Headless<'_>) -> PostId {
    let seed = seed_post(h.root_id);
    h.seed = Some(Seed::Pending(seed));
    seed
}

#[allow(clippy::unnecessary_wraps, reason = "a certifier that never fails")]
fn certifies(_: u64) -> Result<(), Unavailable> {
    Ok(())
}

fn taken_signal(id: AgentId, seed: PostId) -> Signal {
    let posts = NonEmpty::one(seed);
    fact_signal(id, 4, Record::Control(Control::Taken { posts }))
}

fn take_seed(h: &mut Headless<'_>, seed: PostId) {
    h.accept(taken_signal(h.root_id, seed));
}

/// The JSON result of a frontend that has seen `signals` and ended with `verdict`.
fn result_after(
    signals: impl IntoIterator<Item = Signal>,
    verdict: &Result<(), String>,
) -> serde_json::Value {
    let (mut out, mut err) = (io::sink(), io::sink());
    let mut h = Headless::new(ROOT, &mut out, &mut err, false);
    for signal in signals {
        h.accept(signal);
    }
    serde_json::from_str(&result_json(&h, verdict, Duration::ZERO)).unwrap()
}

#[test]
fn a_recovered_worker_panic_is_an_error_in_the_json_result() {
    let panic = Forensic::Error {
        text: format!("{WORKER_PANIC_PREFIX}boom"),
    };
    let result = result_after([fact_signal(ROOT, 1, Record::Forensic(panic))], &Ok(()));
    assert_eq!(result["is_error"], true);
    assert_eq!(result["stop_reason"], "panicked");
}

#[test]
fn only_the_roots_turns_are_counted() {
    let turns = [(ROOT, 1), (ROOT, 2), (HELPER, 1), (ROOT, 3)];
    let signals = (1..).zip(turns).map(|(line, (agent, turn))| {
        let started = Forensic::TurnStarted {
            turn,
            tuning: crate::provider::Tuning::initial(),
            via: None,
        };
        fact_signal(agent, line, Record::Forensic(started))
    });
    assert_eq!(result_after(signals, &Ok(()))["num_turns"], 3);
}

/// The shared table of records, then what it lacks: a turn and two calls.
#[test]
fn what_stderr_shows_of_each_record() {
    let call = |cmd: &str, intent: Option<&str>| {
        Record::Display(ViewEvent::ToolCall {
            tool: "ral".into(),
            cmd: cmd.into(),
            summary: intent.map(Into::into),
        })
    };
    let turn = Forensic::TurnStarted {
        turn: 5,
        tuning: crate::provider::Tuning::initial(),
        via: None,
    };
    let records = crate::record::event_table().into_iter().chain([
        Record::Forensic(turn),
        call("exarch-look 'seen.png'\necho done", Some("Look")),
        call("echo hi", None),
    ]);
    let (mut out, mut err) = (io::sink(), Vec::new());
    let mut h = Headless::new(ROOT, &mut out, &mut err, false);
    for (line, record) in (1..).zip(records) {
        h.accept(fact_signal(ROOT, line, record));
    }
    let err = String::from_utf8(err).unwrap();
    assert_eq!(err, include_str!("tests/stderr.txt"));
}

#[test]
fn an_answer_is_shown_once_on_a_terminal_or_off_it() {
    let said = |text: &str| Signal::Transient(ROOT, Transient::Token(text.into()));
    let ending = || Signal::Transient(ROOT, Transient::Boundary);
    let fault = || Signal::Transient(ROOT, Transient::Fault { text: "!".into() });
    let answer =
        |line, text| fact_signal(ROOT, line, crate::agent::testkit::answer_row(text).into());
    for (terminal, shown) in [
        (false, "!\none two\nwhole\n"),
        (true, "lost\none \n!\ntwo\nwho\nwhole\n"),
    ] {
        let (mut out, mut err) = (io::sink(), Vec::new());
        let mut h = Headless::new(ROOT, &mut out, &mut err, terminal);
        for signal in [
            said("lost"),
            ending(),
            said("one "),
            fault(),
            said("two"),
            answer(1, "one two"),
            ending(),
            said("who"),
            answer(2, "whole"),
        ] {
            h.accept(signal);
        }
        assert_eq!(String::from_utf8(err).unwrap(), shown);
    }
}

#[test]
fn cards_faults_and_elisions_reach_stderr_and_fail_nothing() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut h = Headless::new(ROOT, &mut out, &mut err, false);
    let card = Card(vec![Mark::Raw {
        bytes: b"a rendered surface".to_vec(),
    }]);
    h.accept(fact_signal(
        ROOT,
        1,
        Record::Display(ViewEvent::Card { card }),
    ));
    let fault = |text: &str| Transient::Fault { text: text.into() };
    h.accept(Signal::Transient(HELPER, fault("disk is full")));
    let text = "elided".into();
    h.accept(Signal::Transient(ROOT, Transient::Elided { text }));
    let seed = track_seed(&mut h);
    take_seed(&mut h, seed);
    h.accept(status_signal(ROOT, 5, Status::Replied(FOValue::Unit)));
    assert_eq!(h.verdict(certifies), Ok(()));
    assert!(!h.panicked);
    let err = String::from_utf8(err).unwrap();
    for shown in ["a rendered surface", "disk is full", "elided"] {
        assert!(err.contains(shown), "{err:?}");
    }
}

/// A structured reply is embedded as written, and the line keeps the keys in
/// the order a harness has always read them.
#[test]
fn a_structured_reply_is_embedded_verbatim_in_the_lines_key_order() {
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(ROOT, &mut sink_out, &mut sink_err, false);
    h.reply = Some(FOValue::Map {
        entries: vec![
            ("z".into(), FOValue::Int { value: 1 }),
            (
                "a".into(),
                ral_core::data::datum::tag(
                    "some",
                    Some(FOValue::Bytes {
                        value: b"hi".to_vec(),
                    }),
                ),
            ),
        ]
        .into(),
    });
    assert_eq!(
        result_json(&h, &Err("boom".into()), Duration::from_millis(5)),
        concat!(
            r#"{"type":"result","is_error":true,"result":{"z":1,"a":{"some":"aGk="}},"#,
            r#""stop_reason":"no_reply","num_turns":0,"duration_ms":5,"total_cost_usd":0.0,"#,
            r#""usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":null,"#,
            r#""cache_read_input_tokens":null,"unreported_turns":0},"error":"boom"}"#,
        )
    );
}

#[test]
fn only_the_first_root_status_after_the_exact_take_can_finish_the_frontend() {
    let root = AgentId::new(1);
    let helper = AgentId::new(2);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut h = Headless::new(root, &mut out, &mut err, false);
    let seed = track_seed(&mut h);
    h.accept(status_signal(root, 3, Status::Failed(Cause::Restarted)));
    assert!(!h.finished());
    h.accept(fact_signal(
        helper,
        3,
        Record::Control(Control::Taken {
            posts: NonEmpty::one(seed),
        }),
    ));
    h.accept(status_signal(root, 4, Status::Stopped));
    assert!(!h.finished());
    take_seed(&mut h, seed);
    h.accept(status_signal(helper, 5, Status::Stopped));
    h.accept(Signal::Transient(
        helper,
        Transient::Died {
            reason: Cause::Panicked("helper".into()),
            failures: vec![],
        },
    ));
    h.accept(Signal::Transient(
        root,
        Transient::Fault {
            text: "nonterminal".into(),
        },
    ));
    assert!(!h.finished());
    h.accept(status_signal(root, 6, Status::Replied(FOValue::Unit)));
    h.accept(status_signal(root, 7, Status::Stopped));
    assert!(h.finished());
    let verdict = h.verdict(|line| {
        assert_eq!(
            line, 6,
            "the first status after the take is the one certified"
        );
        Ok(())
    });
    assert_eq!(verdict, Ok(()));
    assert_eq!(h.reply, Some(FOValue::Unit));
}

#[test]
fn withdrawal_of_the_staged_seed_ends_the_wait() {
    let (mut out, mut err) = (io::sink(), io::sink());
    let mut h = Headless::new(ROOT, &mut out, &mut err, false);
    let seed = track_seed(&mut h);
    h.accept(fact_signal(
        h.root_id,
        3,
        Record::Control(Control::Withdrawn {
            posts: NonEmpty::one(seed),
        }),
    ));
    assert!(h.finished());
    assert!(h.verdict(certifies).unwrap_err().contains("withdrawn"));
}

#[test]
fn an_uncertified_status_is_refused_and_death_never_promotes_it() {
    let root = AgentId::new(1);
    for died in [false, true] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut headless = Headless::new(root, &mut out, &mut err, false);
        let seed = track_seed(&mut headless);
        take_seed(&mut headless, seed);
        headless.accept(status_signal(
            root,
            5,
            Status::Replied(FOValue::String {
                value: "not durable".into(),
            }),
        ));
        if died {
            headless.accept(Signal::Transient(
                root,
                Transient::Died {
                    reason: Cause::Ended,
                    failures: vec!["sync failed".into()],
                },
            ));
        }
        assert!(headless.finished());
        let why = headless
            .verdict(|line| {
                assert_eq!(line, 5);
                Err(Unavailable::Ended)
            })
            .unwrap_err();
        assert!(why.starts_with(UNCERTIFIED), "{why}");
        assert!(headless.reply.is_none());
    }
}

#[test]
fn a_headless_reply_is_not_printed_when_its_line_cannot_be_certified() {
    let root = frontend_root(Script::new(), true);
    let root_id = root.id();
    let recorder = root.emitter().clone();
    let text = "settled".into();
    let settled = recorder.emit(ViewEvent::Thinking { text }).unwrap();
    let line = settled.locus().seq().commit();
    recorder.before_sync(|| Err(io::Error::other("injected sync failure")));
    // The host may sync at once, so all is set before it starts.
    let host = testkit::host(root);
    let seed = seed_post(root_id);
    let reply = || FOValue::String {
        value: "not durable".into(),
    };
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let (tx, rx) = crate::agent_directory::channel();
        for signal in [
            Signal::Born(root_id, None),
            taken_signal(root_id, seed),
            status_signal(root_id, line, Status::Replied(reply())),
        ] {
            tx.send_signal(signal).unwrap();
        }
        let shown = attend(&host, &rx, seed, format);
        let why = shown.verdict.unwrap_err();
        assert!(why.starts_with(UNCERTIFIED), "{why}");
        assert!(!shown.out.contains("not durable"), "{}", shown.out);
    }
    assert_eq!(
        host.end(),
        [recorder.check_available().unwrap_err().to_string()]
    );
}

#[test]
fn a_dead_root_is_the_verdict_and_a_panic_the_json_stop_reason() {
    let (mut out, mut err) = (io::sink(), io::sink());
    let mut h = Headless::new(ROOT, &mut out, &mut err, false);
    let reason = Cause::Panicked("whole owner".into());
    let failure = reason.to_string();
    let failures = vec![];
    h.accept(Signal::Transient(
        ROOT,
        Transient::Died { reason, failures },
    ));
    let verdict = h.verdict(|_| unreachable!("nothing settled"));
    assert_eq!(verdict, Err(failure.clone()));
    let json: serde_json::Value =
        serde_json::from_str(&result_json(&h, &verdict, Duration::ZERO)).unwrap();
    assert_eq!(json["stop_reason"], "panicked");
    assert_eq!(json["error"], failure);
}
