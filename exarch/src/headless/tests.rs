use super::*;
use crate::agent::Agent;
use crate::agent::testkit::{self, ral_call, scripted, set_provider};
use crate::host::Host;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Commit, Display, Forensic, NonEmpty, Transcript, Unavailable};
use ral_core::data::FOValue;
use std::time::Duration;

mod host;
mod late_failure;
mod provider_stream;

const WAIT: Duration = Duration::from_secs(5);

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

fn run_frontend(host: &Host, seed: PostId, format: OutputFormat) -> Result<(), String> {
    Headless::new(host.children()[0], &mut io::stdout(), &mut io::stderr()).run(
        &host.port(),
        host.feed(),
        &SessionInfo {
            system_size: 0,
            system_files: &[],
            profile: "dangerous",
            extend: None,
            restrict_files: &[],
            cwd: &ral_core::host::cwd().expect("test process has a cwd"),
        },
        &Provider::scripted("test-model", Script::new()),
        host.run_dir(),
        seed,
        format,
    )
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
        number - 1,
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
        1,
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

fn take_seed(h: &mut Headless<'_>, seed: PostId) {
    h.accept(fact_signal(
        h.root_id,
        4,
        Record::Control(Control::Taken {
            posts: NonEmpty::one(seed),
        }),
    ));
}

/// A recovered worker panic remains an error in the JSON projection.
#[test]
fn recovered_worker_panic_reports_error_not_success() {
    let root = AgentId::new(1);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    h.accept(fact_signal(
        root,
        1,
        Record::Forensic(Forensic::Error {
            text: format!("{WORKER_PANIC_PREFIX}boom"),
        }),
    ));
    let out = result_json(&h, &Ok(()), std::time::Duration::ZERO);
    let v: serde_json::Value = serde_json::from_str(&out).expect("result is JSON");
    assert_eq!(v["is_error"], serde_json::json!(true), "{out}");
    assert_eq!(v["stop_reason"], serde_json::json!("panicked"), "{out}");
}

/// A `Forensic::TurnStarted` fact through the real live path — `Sink::accept`,
/// used by production — folded into blocks and drawn from
/// there.  A child's own turns never count toward root's.
#[test]
fn num_turns_counts_root_turns() {
    let root: AgentId = AgentId::new(1);
    let sub: AgentId = AgentId::new(2);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    let mut seq = 0u64;
    let mut turn_started = |id: AgentId, turn: u64| {
        seq += 1;
        fact_signal(
            id,
            seq,
            Record::Forensic(Forensic::TurnStarted {
                turn,
                tuning: crate::provider::Tuning::initial(),
                via: None,
            }),
        )
    };
    for turn in [1, 2, 3, 4, 5] {
        h.accept(turn_started(root, turn));
    }
    h.accept(turn_started(sub, 1));
    let out = result_json(&h, &Ok(()), std::time::Duration::ZERO);
    let v: serde_json::Value = serde_json::from_str(&out).expect("result is JSON");
    assert_eq!(v["num_turns"], serde_json::json!(5), "{out}");
}

/// A `Display::Card` fact reaches stderr only through the view fold
/// `Sink::accept` drives.
#[test]
fn a_card_fact_reaches_stderr_through_the_view_fold() {
    let root: AgentId = AgentId::new(1);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    let card = Card(vec![Mark::Raw {
        bytes: b"a rendered surface".to_vec(),
    }]);
    h.accept(fact_signal(
        root,
        1,
        Record::Display(Display::Card { card }),
    ));
    let err = String::from_utf8_lossy(&sink_err);
    assert!(
        err.contains("a rendered surface"),
        "the fact's card must reach stderr: {err:?}"
    );
}

/// A terminal recording failure announced by its owner, or a channel elision
/// marker, reaches stderr from any source agent.
#[test]
fn a_transient_fault_reaches_stderr_from_any_agent() {
    let root: AgentId = AgentId::new(1);
    let sub: AgentId = AgentId::new(2);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    h.accept(Signal::Transient(
        sub,
        Transient::Fault {
            text: "disk is full".into(),
        },
    ));
    let err = String::from_utf8_lossy(&sink_err);
    assert!(err.contains("disk is full"), "{err:?}");
}

/// An object stays an object: stringifying it would double-encode the
/// structure, leaving the harness to parse JSON out of a JSON string.
#[test]
fn structured_result_is_faithful_not_stringified() {
    let root: AgentId = AgentId::new(1);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    h.reply = Some(ral_core::data::FOValue::Map {
        entries: vec![(
            "files".into(),
            ral_core::data::FOValue::List {
                items: vec![
                    ral_core::data::FOValue::String {
                        value: "a.rs".into(),
                    },
                    ral_core::data::FOValue::String {
                        value: "b.rs".into(),
                    },
                ]
                .into(),
            },
        )]
        .into(),
    });
    let out = result_json(&h, &Ok(()), std::time::Duration::ZERO);
    let v: serde_json::Value = serde_json::from_str(&out).expect("result is JSON");
    assert!(
        v["result"].is_object(),
        "a structured reply stays structured, not stringified: {out}"
    );
    assert_eq!(v["result"]["files"][0], serde_json::json!("a.rs"), "{out}");
    assert_eq!(v["is_error"], serde_json::json!(false), "{out}");
}

/// A root that finished without calling `reply` fails honestly: null
/// `result`, `is_error`, and `no_reply` rather than the flattering
/// "completed".
#[test]
fn no_reply_root_is_error_with_null_result() {
    let root: AgentId = AgentId::new(1);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let h = Headless::new(root, &mut sink_out, &mut sink_err);
    let out = result_json(
        &h,
        &Err("ended without calling `reply`".to_string()),
        std::time::Duration::ZERO,
    );
    let v: serde_json::Value = serde_json::from_str(&out).expect("result is JSON");
    assert_eq!(v["is_error"], serde_json::json!(true), "{out}");
    assert_eq!(v["result"], serde_json::Value::Null, "{out}");
    assert_eq!(v["stop_reason"], serde_json::json!("no_reply"), "{out}");
}

/// Through the real `FOValue -> user_json` projection, not just
/// `result_json`'s JSON-in JSON-out shape: no quoting inside quoting.
#[test]
fn user_json_projected_result_keeps_a_string_reply_raw() {
    let root: AgentId = AgentId::new(1);
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(root, &mut sink_out, &mut sink_err);
    let payload = ral_core::data::FOValue::String {
        value: "plain text reply".into(),
    };
    h.reply = Some(payload);
    let out = result_json(&h, &Ok(()), std::time::Duration::ZERO);
    let v: serde_json::Value = serde_json::from_str(&out).expect("result is JSON");
    assert_eq!(v["result"], serde_json::json!("plain text reply"), "{out}");
}

/// A structured reply is embedded as written, and the line keeps the keys in
/// the order a harness has always read them.
#[test]
fn a_structured_reply_is_embedded_verbatim_in_the_lines_key_order() {
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(AgentId::new(1), &mut sink_out, &mut sink_err);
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
    let mut h = Headless::new(root, &mut out, &mut err);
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
    let mut h = Headless::new(AgentId::new(1), &mut out, &mut err);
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
        let mut headless = Headless::new(root, &mut out, &mut err);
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
        assert!(
            why.starts_with("the reply was recorded but could not be certified: "),
            "{why}"
        );
        assert!(headless.reply.is_none());
    }
}

#[test]
fn a_headless_reply_is_not_printed_when_its_line_cannot_be_certified() {
    let root = frontend_root(Script::new(), true);
    let root_id = root.id();
    let recorder = root.seam().clone();
    let host = testkit::host(root);
    recorder.before_sync(|| Err(io::Error::other("injected sync failure")));
    let line = recorder
        .emit(Display::Answer {
            text: "settled".into(),
        })
        .unwrap()
        .locus()
        .seq()
        .commit();
    let seed = seed_post(root_id);
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let (tx, rx) = crate::port::channel();
        for signal in [
            Signal::Born(root_id, crate::port::Born::for_test("main", None)),
            fact_signal(
                root_id,
                4,
                Record::Control(Control::Taken {
                    posts: NonEmpty::one(seed),
                }),
            ),
            status_signal(
                root_id,
                line,
                Status::Replied(FOValue::String {
                    value: "not durable".into(),
                }),
            ),
        ] {
            tx.send_signal(signal).unwrap();
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let why = Headless::new(root_id, &mut out, &mut err)
            .run(
                &host.port(),
                &rx,
                &SessionInfo {
                    system_size: 0,
                    system_files: &[],
                    profile: "dangerous",
                    extend: None,
                    restrict_files: &[],
                    cwd: &ral_core::host::cwd().unwrap(),
                },
                &Provider::scripted("test-model", Script::new()),
                host.run_dir(),
                seed,
                format,
            )
            .unwrap_err();
        assert!(
            why.starts_with("the reply was recorded but could not be certified: "),
            "{why}"
        );
        assert!(!String::from_utf8(out).unwrap().contains("not durable"));
    }
    assert_eq!(
        host.end(),
        [recorder.check_available().unwrap_err().to_string()]
    );
}

#[test]
fn root_terminal_panic_is_the_verdict_and_json_panic_reason() {
    let root = AgentId::new(1);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut headless = Headless::new(root, &mut out, &mut err);
    let cause = Cause::Panicked("whole owner".into());
    let failure = cause.to_string();
    headless.accept(Signal::Transient(
        root,
        Transient::Died {
            reason: cause,
            failures: vec![],
        },
    ));
    let verdict = headless.verdict(|_| unreachable!("nothing settled"));
    assert_eq!(verdict, Err(failure.clone()));
    let json: serde_json::Value =
        serde_json::from_str(&result_json(&headless, &verdict, Duration::ZERO)).unwrap();
    assert_eq!(json["stop_reason"], "panicked");
    assert_eq!(json["error"], failure);
}

#[test]
fn bus_elision_is_visible_but_never_a_headless_failure() {
    let root = AgentId::new(1);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut headless = Headless::new(root, &mut out, &mut err);
    headless.accept(Signal::Transient(
        root,
        Transient::Elided {
            text: "elided".into(),
        },
    ));
    let seed = track_seed(&mut headless);
    take_seed(&mut headless, seed);
    headless.accept(status_signal(root, 5, Status::Replied(FOValue::Unit)));
    assert_eq!(headless.verdict(certifies), Ok(()));
    assert!(!headless.panicked);
    drop(headless);
    assert!(String::from_utf8(err).unwrap().contains("elided"));
}
