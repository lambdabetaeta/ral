use super::*;
use crate::agent::roster::summary;
use crate::agent::testkit::{TestAgent, ral_call, single_input};
use crate::agent::{Agent, TestLaunch};
use crate::bus::{AgentMailbox, FleetBus, Input, Next, Signal, Then};
use crate::card::Card;
use crate::enquiry::AgentInfo;
use crate::enquiry::{
    Add, Evict, Grep, Message, Name, Note, Pin, Reading, Selection, Spec, Start, Turns,
};
use crate::provider::{
    Provider,
    scripted::{Reply, Script},
};
use crate::record::EditAuthority;
use crate::record::Status;
use crate::record::{AgentLog, commits};
use crate::record::{Cause, Memory, SeedKind, Voice};
use crate::record::{Display, Record, Span, Transient};
use crate::schedule::{Asked, parse_duration};
use ral_core::data::datum::tag;
use ral_core::fact::{DecodeCause, DecodeFailure};
use ral_core::protocol::Marshalled;
use regex::Regex;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn with_fleet_enquiries<R>(
    fuel: u32,
    configure: impl FnOnce(&mut crate::agent::fleet::Launch),
    f: impl FnOnce(&mut Dispatch<'_>, Arc<Fleet>, &mut AgentMailbox) -> R,
) -> R {
    let mut launch = TestLaunch::new("system");
    launch.policy.fuel = fuel;
    let mut agent = Agent::for_test_with(launch).unwrap();
    configure(
        &mut Arc::get_mut(&mut agent.fleet)
            .expect("unlaunched root owns its fleet")
            .launch,
    );
    let fleet = Arc::clone(&agent.fleet);
    let address = agent.address().clone();
    let mut dispatch = Dispatch::new(&mut agent.body, &address, &fleet);
    let answer = f(&mut dispatch, Arc::clone(&fleet), &mut agent.mailbox);
    fleet.registry.exit_root(address.id(), Cause::Ended);
    let failures = agent.body.nursery.join_all();
    assert!(failures.is_empty(), "helper teardown failed: {failures:?}");
    answer
}

fn with_enquiries<R>(f: impl FnOnce(&mut Dispatch<'_>, &mut AgentMailbox) -> R) -> R {
    with_spawnable_enquiries(3, |enquiries, _, mailbox| f(enquiries, mailbox))
}

fn one_appended_line(dir: &ral_core::own::OwnDir, before: &[u8]) -> Vec<Record> {
    let bytes = dir.read(crate::record::RECORD).unwrap();
    let line = bytes
        .strip_prefix(before)
        .and_then(|tail| tail.strip_suffix(b"\n"))
        .expect("the recorded prefix is followed by a terminated append");
    assert!(!line.contains(&b'\n'), "expected exactly one appended line");
    crate::record::parse_line(line)
        .expect("the appended line is sealed")
        .1
}

fn agent_records(seam: &crate::record::Emitter) -> Vec<Record> {
    commits(seam)
        .into_iter()
        .flat_map(|commit| {
            commit
                .into_records()
                .into_iter()
                .map(crate::record::Recorded::into_value)
        })
        .collect()
}

fn post_message(actor: &AgentAddress, target: &AgentAddress, text: &str) {
    actor
        .message(target, text.into(), |_| {
            NonEmpty::one(
                Forensic::SystemNote {
                    text: format!("fixture message to {}", target.name()),
                }
                .into(),
            )
        })
        .unwrap();
}

fn append_prompt_and_answer(log: &mut AgentLog, prompt: &str, answer: &str) {
    log.append_user(prompt.to_string(), None, Voice::Human, None)
        .expect("prompt");
    log.append_assistant(genai::chat::ChatMessage::assistant(answer), None)
        .expect("answer");
}

impl Dispatch<'_> {
    /// `request` as a wire peer sends it: encoded by the vocabulary, and
    /// decoded again on arrival.
    pub(super) fn ask(&mut self, request: Request) -> Result<FOValue, Error> {
        self.enquire(request.encode())
    }

    fn observe(&self) -> FleetBus {
        self.fleet
            .take_feed()
            .expect("a test fleet's unclaimed feed")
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

pub(super) fn listed(enquiries: &mut Dispatch<'_>) -> Vec<AgentInfo> {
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

fn with_granted_enquiries<R>(
    f: impl FnOnce(&mut Dispatch<'_>, &crate::bus::AgentMailbox) -> R,
) -> R {
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.allow_schedule = true;
    let mut agent = crate::agent::Agent::for_test_with(launch).unwrap();
    take_seed(&mut agent.mailbox, &agent.fleet);
    let mailbox = &agent.mailbox;
    let mut dispatch = Dispatch::new(&mut agent.body, mailbox.address(), &agent.fleet);
    f(&mut dispatch, mailbox)
}

fn with_spawnable_enquiries<R>(
    fuel: u32,
    f: impl FnOnce(&mut Dispatch<'_>, Arc<Fleet>, &mut AgentMailbox) -> R,
) -> R {
    with_fleet_enquiries(fuel, |_| {}, f)
}

fn next_input(mailbox: &mut AgentMailbox, fleet: &Fleet) -> Input {
    let root = mailbox.address().root().id();
    let registry = fleet.registry.clone();
    let (done, wait) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(10)).is_err() {
            registry.exit_root(root, Cause::Cancelled);
        }
    });
    let next = mailbox.next_with(true, |id| fleet.registry.get(id));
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

fn wait_at_rest(helper: &AgentAddress) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (live, working) = helper
            .inspect(|view| (view.is_live(), view.working()))
            .unwrap();
        assert!(live, "the helper ended before resting");
        if !working {
            return;
        }
        assert!(Instant::now() < deadline, "the helper never rested");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Hands the parent bytes from a real run's `start` enquiry to `f`.
struct Capture<F, R> {
    f: Option<F>,
    out: Option<R>,
}

impl<F: FnOnce(Marshalled) -> R, R> Host for Capture<F, R> {
    fn surface(&mut self, _val: &FOValue) {}

    fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error> {
        let Ok(Request::Agents(Agents::Start(Start { parent, .. }))) = Request::decode(&req) else {
            panic!("a start request carries its marshalled parent")
        };
        let f = self.f.take().expect("one enquiry per run");
        self.out = Some(f(parent));
        Ok(FOValue::Unit)
    }
}

fn with_parent<R>(
    enquiries: &mut Dispatch<'_>,
    f: impl FnOnce(&mut Dispatch<'_>, Marshalled) -> R,
) -> R {
    parent_by(
        enquiries,
        r"exarch-agents `start [prompt: #'go'#, name: 'capture', type: `amnemon, grant: `inherit, model: `inherit]",
        f,
    )
}

/// [`with_parent`], with the parent marshalled by running `source`.
fn parent_by<R>(
    enquiries: &mut Dispatch<'_>,
    source: &str,
    f: impl FnOnce(&mut Dispatch<'_>, Marshalled) -> R,
) -> R {
    let (out, report) = run_start(enquiries, source, f);
    out.unwrap_or_else(|| panic!("the run never enquired: {report:?}"))
}

/// Runs `source` as a `start` enquiry: what `f` made of it, if the run reached
/// the host, and the run's report.
fn run_start<R>(
    enquiries: &mut Dispatch<'_>,
    source: &str,
    f: impl FnOnce(&mut Dispatch<'_>, Marshalled) -> R,
) -> (Option<R>, ral_core::protocol::Report) {
    let parent = crate::boot::test_transport();
    let mut host = Capture {
        f: Some(move |parent| f(enquiries, parent)),
        out: None,
    };
    let report = ral_core::carrier::dispatch_to_report(
        &parent,
        ral_core::protocol::Run::captured(source, ral_core::source::SourceOrigin::named("<test>")),
        &mut host,
        None,
    )
    .expect("an identity engine never disconnects");
    (host.out, report)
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
                .enquire(family_req(class, "no-such-tag", None))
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
            enquiries.audit().as_deref(),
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
        let recorder = enquiries.body.log.seam();
        let _prerequisite = recorder
            .emit(Forensic::SystemNote {
                text: "unsynced work".into(),
            })
            .unwrap();
        let start = commits(recorder).len();
        let syncs = recorder.sync_count();
        enquiries.ask(Request::Schedules(Schedules::List)).unwrap();
        let recorder = enquiries.body.log.seam();
        assert_eq!(commits(recorder).len(), start);
        assert_eq!(recorder.sync_count(), syncs);

        enquiries
            .ask(message_req("nobody", "hi"))
            .expect_err("no such helper");
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs);
        assert!(enquiries.audit().is_none());

        enquiries.ask(add_req("2h", "nightly", "wake")).unwrap();
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs + 1);
        enquiries.ask(remove_req("nightly")).unwrap();
        let recorder = enquiries.body.log.seam();
        assert_eq!(recorder.sync_count(), syncs + 2);

        let lines = commits(recorder);
        let [refusal, booking, removal] = &lines[start..] else {
            panic!("expected one line for each attempted act");
        };
        assert!(matches!(refusal.values().as_slice(), [
            Record::Display(Display::HarnessCall { verb, failed: true, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if *verb == EnquiryAction::Message));
        assert!(matches!(booking.values().as_slice(), [
            Record::Control(Control::Scheduled { label, .. }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { text }),
        ] if label == "nightly" && *verb == EnquiryAction::Schedule && text == "scheduled 'nightly'"));
        assert!(matches!(removal.values().as_slice(), [
            Record::Control(Control::Unscheduled { label }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if label == "nightly" && *verb == EnquiryAction::Unschedule));
        recorder.assert_synced_through(removal.number());

        let audit = enquiries.audit().expect("the bookings landed");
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
fn foreground_enquiries_mutate_the_attending_body() {
    let mut agent = crate::agent::Agent::for_test("system").unwrap();
    take_seed(&mut agent.mailbox, &agent.fleet);
    let result = agent.ral(
        &ral_core::process::SessionScope::default().child(),
        "exarch-agents `reply 'returned state'",
        5,
    );
    assert!(!result.failed, "{}", result.text);
    assert_eq!(agent.body.reply, Some(text("returned state")));
}

fn take_seed(mailbox: &mut AgentMailbox, fleet: &Fleet) {
    crate::bus::stage(vec![(
        mailbox.address().clone(),
        SeedKind::Prompt,
        "test".into(),
    )])
    .unwrap();
    assert!(matches!(next_input(mailbox, fleet), Input::Seed { .. }));
}

fn request_failure(cause: DecodeFailure) -> Reason {
    Reason::Protocol(Box::new(ProtocolFailure::Decode {
        kind: ProtocolData::Request,
        operation: "exarch enquiry".into(),
        cause,
    }))
}
