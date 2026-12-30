use super::*;
use crate::agent::Agent;
use crate::agent::testkit::{self, ral_call, scripted, set_provider};
use crate::agent_directory::{Emitter, LiveStates, LiveUpdate, SentStates};
use crate::card::{Card, RawBytes};
use crate::host::Host;
use crate::policy::Sandbox;
use crate::provider::Provider;
use crate::provider::scripted::{Reply, Script};
use crate::record::{
    Commit, Cursor, Forensic, NonEmpty, Transcript, Transient, Unavailable, ViewEvent,
};
use ral_core::Value;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use std::sync::{Arc, OnceLock};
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

fn run_frontend(host: &Host, seed: PostId, format: OutputFormat) -> Shown {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let sandbox = Sandbox::for_test("dangerous");
    let info = SessionInfo {
        differs: None,
        system_size: 0,
        system_files: &[],
        sandbox: &sandbox,
        config: &[],
        folder: host.run_dir().path(),
        at: None,
    };
    let not_given = ["A".into(), "B".into()];
    let card = format!(
        "{:?}",
        crate::card::session::session_card(&info, &not_given)
    );
    assert!(
        card.contains("not given") && card.contains("A, B"),
        "{card}"
    );
    let verdict = Headless::new(host.children()[0], seed, &mut out, &mut err, false).run(
        &host.directory(),
        &info,
        Some(Provider::scripted("test-model", Script::new()).selected()),
        &not_given,
        host.run_dir(),
        format,
    );
    Shown {
        verdict,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

/// The run's commits, once they and its agents' states are as `done` wants.
fn until_run(host: &Host, mut done: impl FnMut(&[Commit], &[LiveUpdate]) -> bool) -> Vec<Commit> {
    testkit::until_lines(&host.fleet().log, Cursor::start(), |commits, agents| {
        done(commits, &agents.changed(&mut SentStates::default()))
    })
}

fn count(commits: &[Commit], id: AgentId, wanted: impl Fn(&Record) -> bool) -> usize {
    (commits.iter())
        .filter(|commit| commit.agent() == id)
        .flat_map(Commit::values)
        .filter(|record| wanted(record))
        .count()
}

fn has_fact(commits: &[Commit], id: AgentId, wanted: impl Fn(&Record) -> bool) -> bool {
    count(commits, id, wanted) > 0
}

/// The run's commits, once the root has settled `jobs` jobs.
fn wait_settled(host: &Host, jobs: usize) -> Vec<Commit> {
    let root = host.children()[0];
    let settled = |record: &Record| matches!(record, Record::Control(Control::JobSettled { .. }));
    until_run(host, |commits, _| count(commits, root, settled) >= jobs)
}

fn row(id: AgentId, number: u64, record: Record) -> Commit {
    Commit::placeholder(id, number, NonEmpty::one(record))
}

fn status_row(id: AgentId, number: u64, status: Status<FOValue>) -> Commit {
    row(id, number, Record::Control(Control::Status { status }))
}

/// The row that closes the batch of a reply.
fn closed(number: u64) -> Commit {
    let message = genai::chat::ChatMessage::assistant(genai::chat::MessageContent::default());
    let answer = Transcript::AssistantMessage {
        turn: 1,
        message,
        stop_reason: None,
        reply_author: None,
    };
    row(ROOT, number, Record::Transcript(answer))
}

fn seed_post() -> PostId {
    PostId::of(&row(
        ROOT,
        2,
        Record::Control(Control::Posted(crate::record::Post {
            sender: crate::record::Sender::Seed(crate::record::SeedKind::Prompt),
            text: "work".into(),
            pictures: Vec::new(),
        })),
    ))
}

#[allow(clippy::unnecessary_wraps, reason = "a certifier that never fails")]
fn certifies(_: u64) -> Result<(), Unavailable> {
    Ok(())
}

fn take_seed(h: &mut Headless<'_>) {
    let posts = NonEmpty::one(seed_post());
    h.commit(&row(
        h.root_id,
        4,
        Record::Control(Control::Taken { posts }),
    ));
}

fn died(reason: Cause, fault: Option<&str>) -> Transient {
    Transient::Died {
        reason,
        fault: fault.map(str::to_owned),
        failures: vec![],
    }
}

/// A run's live states, as headless looks at them.
#[derive(Default)]
struct Looks(LiveStates, SentStates);

impl Looks {
    fn happen(&mut self, id: AgentId, transient: Transient) {
        self.0.hear(id, transient, 0);
    }

    /// One look: the lines written since the last, then the states.
    fn look(&mut self, h: &mut Headless<'_>, lines: &[Commit]) {
        for commit in lines {
            self.0.record(commit);
            h.commit(commit);
        }
        for update in self.0.changed(&mut self.1) {
            h.hear(update);
        }
    }
}

/// The JSON result of a frontend that has seen `commits` and ended with `verdict`.
fn result_after(
    commits: impl IntoIterator<Item = Commit>,
    verdict: &Result<(), String>,
) -> serde_json::Value {
    let (mut out, mut err) = (io::sink(), io::sink());
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, false);
    for commit in commits {
        h.commit(&commit);
    }
    serde_json::from_str(&result_json(&h, verdict, Duration::ZERO)).unwrap()
}

#[test]
fn a_recovered_worker_panic_is_an_error_in_the_json_result() {
    let panic = Forensic::Error {
        text: format!("{WORKER_PANIC_PREFIX}boom"),
    };
    let result = result_after([row(ROOT, 1, Record::Forensic(panic))], &Ok(()));
    assert_eq!(result["is_error"], true);
    assert_eq!(result["stop_reason"], "panicked");
}

#[test]
fn only_the_roots_turns_are_counted() {
    let turns = [(ROOT, 1), (ROOT, 2), (HELPER, 1), (ROOT, 3)];
    let commits = (1..).zip(turns).map(|(line, (agent, turn))| {
        let started = Forensic::TurnStarted {
            turn,
            tuning: crate::provider::Tuning::initial(),
            via: None,
        };
        row(agent, line, Record::Forensic(started))
    });
    assert_eq!(result_after(commits, &Ok(()))["num_turns"], 3);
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
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, false);
    for (line, record) in (1..).zip(records) {
        h.commit(&row(ROOT, line, record));
    }
    let err = String::from_utf8(err).unwrap();
    assert_eq!(err, include_str!("tests/stderr.txt"));
}

#[test]
fn an_answer_is_shown_once_on_a_terminal_or_off_it() {
    let said = |text: &str| Transient::Token(text.into());
    let answer = |line, text| row(ROOT, line, testkit::answer_row(text).into());
    for (terminal, shown) in [
        (false, "!\none two\nwhole\nat once\n▪\nagain\n"),
        (true, "lost\none \n!\ntwo\nwhole\nat once\nag\n▪\nagain\n"),
    ] {
        let (mut out, mut err) = (io::sink(), Vec::new());
        let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, terminal);
        let mut run = Looks::default();
        run.happen(ROOT, said("lost"));
        run.look(&mut h, &[]);
        run.happen(ROOT, Transient::Boundary);
        run.look(&mut h, &[]);
        run.happen(ROOT, said("one "));
        run.look(&mut h, &[]);
        run.happen(HELPER, died(Cause::Ended, Some("!")));
        run.look(&mut h, &[]);
        // Its end is committed before anyone looks.
        run.happen(ROOT, said("two"));
        run.look(&mut h, &[answer(1, "one two")]);
        run.happen(ROOT, Transient::Boundary);
        run.happen(ROOT, said("who"));
        run.look(&mut h, &[]);
        run.look(&mut h, &[answer(2, "whole")]);
        // All of it comes and goes between two looks.
        run.happen(ROOT, said("at once"));
        run.look(&mut h, &[answer(3, "at once")]);
        // An attempt breaks, and the next one is whole before anyone looks.
        run.happen(ROOT, said("ag"));
        run.look(&mut h, &[]);
        run.happen(ROOT, Transient::Boundary);
        let retried = Forensic::Retried {
            error: crate::provider::ProviderError::Cancelled,
        };
        let retried = row(ROOT, 4, Record::Forensic(retried));
        run.look(&mut h, &[retried, answer(5, "again")]);
        let err = String::from_utf8(err).unwrap();
        let retry = " request failed, and is made again for up to 10 minutes: cancelled";
        assert_eq!(err.replace(retry, ""), shown);
    }
}

#[test]
fn what_the_root_does_after_its_reply_is_not_shown() {
    let (mut out, mut err) = (io::sink(), Vec::new());
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, true);
    take_seed(&mut h);
    let mut run = Looks::default();
    let reply = status_row(ROOT, 5, Status::Replied(FOValue::Unit));
    // It goes on with a helper's report before anyone looks.
    run.happen(ROOT, Transient::Token("noted".into()));
    run.look(&mut h, &[reply, closed(6)]);
    assert_eq!(h.verdict(certifies), Ok(()));
    assert_eq!(String::from_utf8(err).unwrap(), "");
}

#[test]
fn cards_and_faults_reach_stderr_and_fail_nothing() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, false);
    let card = Card(vec![Mark::Raw {
        bytes: RawBytes(b"a rendered surface".to_vec()),
    }]);
    h.commit(&row(ROOT, 1, Record::Display(ViewEvent::Card { card })));
    // A helper that began and ended between two looks.
    let mut run = Looks::default();
    run.happen(HELPER, died(Cause::Ended, Some("disk is full")));
    run.look(&mut h, &[]);
    take_seed(&mut h);
    h.commit(&status_row(ROOT, 5, Status::Replied(FOValue::Unit)));
    assert_eq!(h.verdict(certifies), Ok(()));
    assert!(!h.panicked);
    let err = String::from_utf8(err).unwrap();
    for shown in ["a rendered surface", "disk is full"] {
        assert!(err.contains(shown), "{err:?}");
    }
}

/// A structured reply is embedded as written, and the line keeps the keys in
/// the order a harness has always read them.
#[test]
fn a_structured_reply_is_embedded_verbatim_in_the_lines_key_order() {
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut h = Headless::new(ROOT, seed_post(), &mut sink_out, &mut sink_err, false);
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
    let mut h = Headless::new(root, seed_post(), &mut out, &mut err, false);
    h.commit(&status_row(root, 3, Status::Failed(Cause::Restarted)));
    assert!(!h.finished());
    h.commit(&row(
        helper,
        3,
        Record::Control(Control::Taken {
            posts: NonEmpty::one(seed_post()),
        }),
    ));
    h.commit(&status_row(root, 4, Status::Stopped));
    assert!(!h.finished());
    take_seed(&mut h);
    h.commit(&status_row(helper, 5, Status::Stopped));
    let mut run = Looks::default();
    run.happen(helper, died(Cause::Panicked("helper".into()), None));
    run.look(&mut h, &[]);
    assert!(!h.finished());
    h.commit(&status_row(root, 6, Status::Replied(FOValue::Unit)));
    h.commit(&status_row(root, 7, Status::Stopped));
    assert!(!h.finished(), "the reply's batch goes on");
    h.commit(&closed(8));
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
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, false);
    h.commit(&row(
        h.root_id,
        3,
        Record::Control(Control::Withdrawn {
            posts: NonEmpty::one(seed_post()),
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
        let mut headless = Headless::new(root, seed_post(), &mut out, &mut err, false);
        take_seed(&mut headless);
        headless.commit(&status_row(
            root,
            5,
            Status::Replied(FOValue::String {
                value: "not durable".into(),
            }),
        ));
        if died {
            headless.die((Cause::Ended, vec!["sync failed".into()]));
        } else {
            headless.commit(&closed(6));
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

/// A builtin `test-break-sync`, which has the next sync of `recorder`'s run fail.
fn sync_breaking(recorder: Arc<OnceLock<Emitter>>) -> Arc<[BuiltinEntry]> {
    Arc::new([BuiltinEntry::new(
        "test-break-sync".into(),
        testkit::scheme_test_clear_block_forever,
        "test-only: fail the next sync.",
        BuiltinBody::Captured(Arc::new(move |_, _, _| {
            let recorder = recorder.get().expect("the root is there to call this");
            recorder.before_sync(|| Err(io::Error::other("injected sync failure")));
            Ok(Value::UNIT)
        })),
    )])
}

#[test]
fn a_headless_reply_is_not_printed_when_its_line_cannot_be_certified() {
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let recorder = Arc::new(OnceLock::new());
        let builtins = sync_breaking(recorder.clone());
        let definition =
            testkit::dressed(move |runtime| runtime.install_captured_builtins(&builtins));
        let mut launch = crate::agent::TestLaunch {
            definition,
            ..crate::agent::TestLaunch::new("system")
        };
        launch.policy.returns = true;
        let mut root = Agent::for_test_with(launch).unwrap();
        let call = "test-break-sync; exarch-agents `reply 'not durable'";
        let script = Script::new().then(Reply::tool_calls(vec![ral_call("reply", call)]));
        set_provider(&mut root, scripted("test-model", script));
        let recorder = recorder.get_or_init(|| root.emitter().clone()).clone();
        let seed = stage(&root, "please work");
        let host = testkit::host(root);
        let shown = run_frontend(&host, seed, format);
        let why = shown.verdict.unwrap_err();
        assert!(why.starts_with(UNCERTIFIED), "{why}");
        assert!(!shown.out.contains("not durable"), "{}", shown.out);
        assert_eq!(
            host.end(),
            [recorder.check_available().unwrap_err().to_string()]
        );
    }
}

#[test]
fn a_dead_root_is_the_verdict_and_a_panic_the_json_stop_reason() {
    let (mut out, mut err) = (io::sink(), io::sink());
    let mut h = Headless::new(ROOT, seed_post(), &mut out, &mut err, false);
    let reason = Cause::Panicked("whole owner".into());
    let failure = reason.to_string();
    h.die((reason, vec![]));
    let verdict = h.verdict(|_| unreachable!("nothing settled"));
    assert_eq!(verdict, Err(failure.clone()));
    let json: serde_json::Value =
        serde_json::from_str(&result_json(&h, &verdict, Duration::ZERO)).unwrap();
    assert_eq!(json["stop_reason"], "panicked");
    assert_eq!(json["error"], failure);
}
