use super::*;
use crate::agent::loan::Loanable;
use crate::agent::nursery::Nursery;
use crate::agent::roster::summary;
use crate::agent::testkit::{TestAgent, ral_call, single_input};
use crate::agent::{Body, Readings};
use crate::bus::FleetSink;
use crate::bus::{Input, Next, Rest, Then};
use crate::bus::{Signal, channel};
use crate::card::Card;
use crate::enquiry::AgentInfo;
use crate::enquiry::{
    Add, Evict, Grep, Message, Name, Note, Pin, Reading, Selection, Spec, Start, Turns,
};
use crate::provider::{
    Provider,
    scripted::{Reply, Script},
};
use crate::record::ChildStatus;
use crate::record::EditAuthority;
use crate::record::{AgentId, Memory, Voice};
use crate::record::{AgentLog, commits};
use crate::record::{Display, Record, Span, Transient};
use crate::schedule::{Asked, parse_duration};
use ral_core::data::datum::tag;
use ral_core::fact::ExitCode as _;
use ral_core::fact::{DecodeCause, DecodeFailure};
use ral_core::protocol::Marshalled;
use ral_core::shell::runtime::no_enquiry_handler;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn fresh_log() -> AgentLog {
    AgentLog::for_test(AgentId::new(0), "test")
        .expect("session log")
        .0
}

fn with_fleet_enquiries<R>(
    fuel: u32,
    launch: crate::agent::fleet::Launch,
    f: impl FnOnce(AgentEnquiries, Arc<Fleet>, TestAgent) -> R,
) -> R {
    let fleet = Fleet::new(launch);
    let mut spec = crate::agent::testkit::TestAgentSpec::new("parent");
    spec.fuel = fuel;
    spec.returns = true;
    let agent = crate::agent::testkit::test_agent(&fleet, spec).expect("a fresh fleet's trunk");
    let mut owner = Loanable::new(Body {
        log: fresh_log(),
        client: Arc::new(Provider::scripted("test-model", Script::new())),
        nursery: Nursery::default(),
        reply: None,
        failures: Vec::new(),
        pins: BTreeMap::default(),
        schedules: crate::schedule::ScheduleRegistry::new(),
        readings: Readings::new(true),
    });
    let (emit, _rx) = crate::bus::dummy_emitter();
    owner.lend(|loan| {
        let enquiries = AgentEnquiries {
            loan: loan.clone(),
            call: Call {
                handle: (*agent).clone(),
                home: agent.mailbox.home(),
                fleet: fleet.clone(),
                emit,
                acts: AtomicRefCell::new(Vec::new()),
            },
        };
        let answer = f(enquiries, fleet, agent);
        let mut body = loan.get().expect("the test still owns its dispatch");
        let failures = body.nursery.dismiss_all();
        assert!(failures.is_empty(), "helper teardown failed: {failures:?}");
        answer
    })
}

fn with_enquiries<R>(f: impl FnOnce(AgentEnquiries, TestAgent) -> R) -> R {
    with_fleet_enquiries(
        3,
        crate::agent::fleet::Launch::for_test(),
        |enquiries, _, agent| f(enquiries, agent),
    )
}

fn append_prompt_and_answer(log: &mut AgentLog, prompt: &str, answer: &str) {
    log.append_user(prompt.to_string(), None, Voice::Human, None)
        .expect("prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(answer), None)
        .expect("answer");
}

impl AgentEnquiries {
    /// `request` as a wire peer sends it: encoded by the vocabulary, and
    /// decoded again on arrival.
    pub(super) fn ask(&self, request: Request) -> Result<FOValue, Error> {
        self.handle(&request.encode())
    }
}

fn context_evict_request(from: u64, to: u64, note: &str) -> Request {
    Request::Context(Context::Evict(Evict {
        span: Span::new(from, to).expect("a test names a run first turn first"),
        note: Note(note.to_string()),
    }))
}

/// The survey rows an answer carries, in id order.
fn survey_rows(answer: &FOValue) -> &[FOValue] {
    answer
        .field("rows")
        .and_then(FOValue::as_list)
        .expect("a context answer carries its survey rows")
}

fn int_field(value: &FOValue, key: &str) -> i64 {
    value
        .field(key)
        .and_then(FOValue::as_int)
        .unwrap_or_else(|| panic!("record has no Int field `{key}`"))
}

fn str_field<'a>(row: &'a FOValue, key: &str) -> Option<&'a str> {
    row.field(key).and_then(FOValue::as_str)
}

fn text(value: &str) -> FOValue {
    value.to_string().encode()
}

fn family_req(family: &str, label: &str, payload: Option<FOValue>) -> FOValue {
    tag(family, Some(tag(label, payload)))
}

/// The model's plainest spawn record: `` `amnemon ``, inheriting its model.
pub(super) fn spec(prompt: &str, name: &str) -> Spec {
    Spec {
        prompt: prompt.to_string(),
        name: Name(name.to_string()),
        memory: Memory::Amnemon,
        model: Selection::Inherit,
    }
}

pub(super) fn start(parent: Marshalled, spec: Spec) -> Request {
    Request::Agents(Agents::Start(Start { spec, parent }))
}

pub(super) fn start_req(parent: Marshalled, prompt: &str, name: &str) -> Request {
    start(parent, spec(prompt, name))
}

pub(super) fn message_req(to: &str, text: &str) -> Request {
    Request::Agents(Agents::Message(Message {
        to: to.to_string(),
        text: text.to_string(),
    }))
}

/// Unwrap a summary answer into `(live, replied)`.
pub(super) fn summary_counts(answer: &FOValue) -> (usize, usize) {
    let counts = crate::enquiry::Summary::decode(answer).expect("a summary answer");
    (counts.live, counts.replied)
}

pub(super) fn listed(enquiries: &AgentEnquiries) -> Vec<AgentInfo> {
    let rows = enquiries
        .ask(Request::Agents(Agents::List))
        .expect("`list answers the rows");
    Vec::decode(&rows).expect("`list answers roster rows")
}

/// Unwrap a `` `exarch-schedules `` answer into its rows.
fn table(answer: FOValue) -> Vec<FOValue> {
    let FOValue::List { items } = answer else {
        panic!("every `exarch-schedules tag answers the bare table")
    };
    Vec::from(items)
}

fn with_granted_enquiries<R>(f: impl FnOnce(AgentEnquiries, &crate::bus::AgentMailbox) -> R) -> R {
    let mut agent = crate::agent::Agent::for_test_with(crate::agent::TestLaunch {
        allow_schedule: true,
        ..crate::agent::TestLaunch::new("system")
    })
    .unwrap();
    let mailbox = &agent.mailbox;
    let call = Call {
        handle: agent.handle(),
        home: mailbox.home(),
        fleet: agent.fleet.clone(),
        emit: crate::bus::dummy_emitter().0,
        acts: AtomicRefCell::new(Vec::new()),
    };
    agent.body.lend(|loan| {
        f(
            AgentEnquiries {
                loan: loan.clone(),
                call,
            },
            mailbox,
        )
    })
}

fn with_spawnable_enquiries<R>(
    fuel: u32,
    f: impl FnOnce(Arc<AgentEnquiries>, Arc<Fleet>, TestAgent) -> R,
) -> R {
    with_fleet_enquiries(
        fuel,
        crate::agent::fleet::Launch::for_test(),
        |enquiries, fleet, agent| f(Arc::new(enquiries), fleet, agent),
    )
}

fn next_input(mailbox: &mut crate::bus::AgentMailbox) -> Input {
    let address = mailbox.address();
    let (done, wait) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(10)).is_err() {
            address.end(ral_core::process::CancelCause::TimedOut);
        }
    });
    let next = mailbox.next(Rest { pending: true });
    let _ = done.send(());
    watchdog.join().expect("the input watchdog joins");
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = next
    else {
        panic!("expected a queued input before timeout");
    };
    single_input(hand.take(Then::Nothing, vec![]).unwrap().unwrap().1)
}

fn wait_at_rest(helper: &crate::agent::AgentHandle) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while helper.status().unwrap().working() {
        assert!(helper.is_live(), "the helper ended before resting");
        assert!(Instant::now() < deadline, "the helper never rested");
        std::thread::sleep(Duration::from_millis(2));
    }
}

type WithParent<R> = Box<dyn FnOnce(&AgentEnquiries, Marshalled) -> R + Send>;

/// Hands the parent bytes from a real run's `start` enquiry to `f`.
struct Capture<R> {
    enquiries: Arc<AgentEnquiries>,
    f: Mutex<Option<WithParent<R>>>,
    out: Mutex<Option<R>>,
}

impl<R: Send> Host for Capture<R> {
    fn surface(&self, _val: &FOValue) {}

    fn enquire(&self, req: FOValue) -> Result<FOValue, Error> {
        let Ok(Request::Agents(Agents::Start(Start { parent, .. }))) = Request::decode(&req) else {
            panic!("a start request carries its marshalled parent")
        };
        let f = self.f.lock().unwrap().take().expect("one enquiry per run");
        *self.out.lock().unwrap() = Some(f(&self.enquiries, parent));
        Ok(FOValue::Unit)
    }
}

fn with_parent<R: Send + 'static>(
    enquiries: &Arc<AgentEnquiries>,
    f: impl FnOnce(&AgentEnquiries, Marshalled) -> R + Send + 'static,
) -> R {
    parent_by(
        enquiries,
        r"exarch-agents `start [prompt: #'go'#, name: 'capture', type: `amnemon, grant: `inherit, model: `inherit]",
        f,
    )
}

/// [`with_parent`], with the parent marshalled by running `source`.
fn parent_by<R: Send + 'static>(
    enquiries: &Arc<AgentEnquiries>,
    source: &str,
    f: impl FnOnce(&AgentEnquiries, Marshalled) -> R + Send + 'static,
) -> R {
    let (out, report) = run_start(enquiries, source, f);
    out.unwrap_or_else(|| panic!("the run never enquired: {report:?}"))
}

/// Runs `source` as a `start` enquiry: what `f` made of it, if the run reached
/// the host, and the run's report.
fn run_start<R: Send + 'static>(
    enquiries: &Arc<AgentEnquiries>,
    source: &str,
    f: impl FnOnce(&AgentEnquiries, Marshalled) -> R + Send + 'static,
) -> (Option<R>, ral_core::protocol::Report) {
    let parent = crate::boot::test_transport();
    let host = Arc::new(Capture {
        enquiries: enquiries.clone(),
        f: Mutex::new(Some(Box::new(f))),
        out: Mutex::default(),
    });
    let report = ral_core::carrier::dispatch_to_report(
        &parent,
        ral_core::protocol::Run::captured(source, ral_core::source::SourceOrigin::named("<test>")),
        host.clone(),
        None,
    )
    .expect("an identity engine never disconnects");
    let out = host.out.lock().unwrap().take();
    (out, report)
}

#[test]
fn unknown_family_tags_offer_the_written_labels_at_the_class() {
    for (class, tags) in [
        (
            "agents",
            [
                "list", "start", "message", "stop", "dismiss", "reply", "read",
            ]
            .as_slice(),
        ),
        ("schedules", &["list", "add", "remove"]),
        ("pins", &["set", "clear", "read", "list"]),
        ("context", &["survey", "evict"]),
        ("transcript", &["index", "read", "grep"]),
    ] {
        with_enquiries(|enquiries, _agent| {
            let err = enquiries
                .handle(&family_req(class, "no-such-tag", None))
                .expect_err("an unrecognised tag must not answer Ok");
            assert_eq!(
                err.reason,
                request_failure(
                    DecodeFailure::new(DecodeCause::UnknownTag {
                        tag: "no-such-tag".into(),
                        offered: tags.iter().map(|s| (*s).into()).collect()
                    })
                    .payload(class)
                )
            );
        });
    }
}

#[test]
fn the_fragment_keeps_committed_acts_in_the_order_they_landed() {
    with_granted_enquiries(|enquiries, _agent| {
        enquiries
            .ask(add_req("2h", "nightly", "wake"))
            .expect("a valid schedule must succeed");
        enquiries
            .ask(remove_req("nightly"))
            .expect("unscheduling the label just armed must remove it");
        enquiries
            .ask(reply_req(FOValue::String {
                value: "done".into(),
            }))
            .expect("a returning agent's reply must succeed");

        assert_eq!(
            enquiries.call.audit().as_deref(),
            Some(
                "audit: this call had already armed the wakeup 'nightly'; removed the wakeup \
             'nightly'; staged your reply; that work stands; do not repeat it.\n"
            )
        );
    });
}

#[test]
fn enquiry_reads_refusals_and_bookings_pay_only_their_class_budget() {
    use crate::record::{Control, Forensic};

    with_granted_enquiries(|enquiries, _agent| {
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let _prerequisite = recorder
            .emit(Forensic::SystemNote {
                text: "unsynced work".into(),
            })
            .unwrap();
        let start = commits(&recorder).len();
        let syncs = recorder.sync_count();
        enquiries.ask(Request::Schedules(Schedules::List)).unwrap();
        assert_eq!(commits(&recorder).len(), start);
        assert_eq!(recorder.sync_count(), syncs);

        enquiries
            .ask(message_req("nobody", "hi"))
            .expect_err("no such helper");
        assert_eq!(recorder.sync_count(), syncs);
        assert!(enquiries.call.audit().is_none());

        enquiries.ask(add_req("2h", "nightly", "wake")).unwrap();
        assert_eq!(recorder.sync_count(), syncs + 1);
        enquiries.ask(remove_req("nightly")).unwrap();
        assert_eq!(recorder.sync_count(), syncs + 2);

        let lines = commits(&recorder);
        let [refusal, booking, removal] = &lines[start..] else {
            panic!("expected one line for each attempted act");
        };
        assert!(matches!(refusal.values().as_slice(), [
            Record::Display(Display::HarnessCall { verb, failed: true, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if verb == "message"));
        assert!(matches!(booking.values().as_slice(), [
            Record::Control(Control::Scheduled { label, .. }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { text }),
        ] if label == "nightly" && verb == "schedule" && text == "scheduled 'nightly'"));
        assert!(matches!(removal.values().as_slice(), [
            Record::Control(Control::Unscheduled { label }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if label == "nightly" && verb == "unschedule"));
        recorder.assert_synced_through(removal.number());

        let audit = enquiries.call.audit().expect("the bookings landed");
        assert!(
            !audit.contains("message"),
            "refusals do not enter the audit"
        );
    });
}

fn add_req(after: &str, label: &str, prompt: &str) -> Request {
    Request::Schedules(Schedules::Add(Add {
        trigger: Asked::After(parse_duration(after).expect("a test duration parses")),
        label: label.to_string(),
        prompt: prompt.to_string(),
    }))
}

fn remove_req(label: &str) -> Request {
    Request::Schedules(Schedules::Remove(label.to_string()))
}

fn reply_req(value: FOValue) -> Request {
    Request::Agents(Agents::Reply(value))
}

mod agents;
mod context;
mod pins;
mod schedules;
#[cfg(unix)]
mod wire;

#[test]
fn a_enquiries_dispatch_returns_its_state_and_retained_enquiries_answer_no_enquiries() {
    let mut agent = crate::agent::Agent::for_test("system").unwrap();
    let transport = Arc::clone(agent.engine().identity());
    let recorder = agent.recorder();
    let call = Call {
        handle: agent.handle(),
        home: agent.mailbox.home(),
        fleet: agent.fleet.clone(),
        emit: crate::bus::dummy_emitter().0,
        acts: AtomicRefCell::new(Vec::new()),
    };
    let (report, host) = agent.body.lend(|loan| {
        let host = Arc::new(RunHost {
            enquiries: AgentEnquiries {
                loan: loan.clone(),
                call,
            },
            apply: SurfaceApplier::new(recorder),
        });
        let report = crate::shell_eval::run_shell(
            &*transport,
            "loan test",
            "exarch-agents `reply 'returned state'",
            5,
            host.clone(),
            None,
        )
        .unwrap();
        (report, host)
    });
    assert!(
        matches!(report, ral_core::protocol::Report::Ran(ral_core::protocol::Ran { ending, .. }) if ending.code() == 0)
    );
    assert_eq!(agent.body.reply, Some(text("returned state")));
    let error = host
        .enquire(Request::Agents(Agents::List).encode())
        .unwrap_err();
    assert_eq!(error.reason, no_enquiry_handler().reason);
    assert_eq!(error.hints(), no_enquiry_handler().hints());
}

fn request_failure(cause: DecodeFailure) -> Reason {
    Reason::Protocol(Box::new(ProtocolFailure::Decode {
        kind: ProtocolData::Request,
        operation: "exarch enquiry".into(),
        cause,
    }))
}
