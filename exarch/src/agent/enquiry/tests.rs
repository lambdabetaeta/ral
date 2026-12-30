use super::*;
use crate::agent::roster::summary;
use crate::agent::testkit::{TestAgent, ral_call, single_input};
use crate::agent::{Agent, TestLaunch};
use crate::bus::AgentAddress;
use crate::bus::{AgentLog, AgentMailbox, FollowUp, Next, commits};
use crate::card::Card;
use crate::enquiry::AgentInfo;
use crate::enquiry::{Add, Message, Name, Pin, Selection, Spec, Start};
use crate::provider::{
    Provider,
    scripted::{Reply, Script},
};
use crate::record::Status;
use crate::record::{Cause, Memory, SeedKind, Voice};
use crate::record::{Line, Record, ViewEvent};
use crate::record::{Post, Sender};
use crate::schedule::{RequestedTrigger, parse_duration};
use ral_core::data::datum::tag;
use ral_core::fact::{DecodeCause, DecodeFailure};
use ral_core::protocol::Marshalled;
use std::sync::Arc;
use std::time::Duration;

/// A run's time that no test lives to see.
pub(super) fn later() -> Duration {
    Duration::from_secs(3600)
}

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
    let owner = address.as_owner();
    let exchange = ral_core::process::SessionScope::default();
    let mut dispatch = Dispatch::new(&mut agent.body, &owner, &fleet, &exchange, later(), false);
    let answer = f(&mut dispatch, Arc::clone(&fleet), &mut agent.mailbox);
    fleet.log.exit_root(address.id(), Cause::Ended);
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
    let (_, Line::Local { rows, .. }) =
        crate::record::parse_line(line).expect("the appended line is sealed")
    else {
        panic!("the appended line is one agent's own");
    };
    rows.into_iter().map(Record::from).collect()
}

fn agent_records(emitter: &crate::bus::Emitter) -> Vec<Record> {
    commits(emitter)
        .into_iter()
        .flat_map(|commit| {
            commit
                .into_records()
                .into_iter()
                .map(crate::record::Recorded::into_value)
        })
        .collect()
}

fn post_message(actor: &AgentMailbox, target: &AgentAddress, text: &str) {
    actor
        .message(target, text, |_| {
            crate::record::Forensic::SystemNote {
                text: format!("fixture message to {}", target.name()),
            }
            .into()
        })
        .unwrap();
}

impl Dispatch<'_> {
    /// `request` as a socket peer sends it: encoded by the vocabulary, and
    /// decoded again on arrival.
    pub(super) fn ask(&mut self, request: Request) -> Result<FOValue, Error> {
        self.enquire(
            request.encode(),
            &ral_core::process::SessionScope::default(),
        )
    }
}

fn str_field<'a>(row: &'a FOValue, key: &str) -> Option<&'a str> {
    row.field(key).and_then(FOValue::as_str)
}

fn text(value: &str) -> FOValue {
    value.to_string().encode()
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
    Request::Agents(AgentsRequest::Start(Start { spec, parent }))
}

pub(super) fn start_req(parent: Marshalled, prompt: &str, name: &str) -> Request {
    start(parent, spec(prompt, name))
}

pub(super) fn message_req(to: &str, text: &str) -> Request {
    Request::Agents(AgentsRequest::Message(Message {
        to: to.to_string(),
        text: text.to_string(),
    }))
}

/// Unwrap a summary answer into `(live, replied)`.
pub(super) fn summary_counts(answer: &FOValue) -> (usize, usize) {
    let counts = crate::enquiry::Summary::decode(answer).expect("a summary answer");
    (counts.live.0, counts.replied.0)
}

pub(super) fn listed(enquiries: &mut Dispatch<'_>) -> Vec<AgentInfo> {
    let rows = enquiries
        .ask(Request::Agents(AgentsRequest::List))
        .expect("`list answers the rows");
    Vec::decode(&rows).expect("`list answers roster rows")
}

fn with_spawnable_enquiries<R>(
    fuel: u32,
    f: impl FnOnce(&mut Dispatch<'_>, Arc<Fleet>, &mut AgentMailbox) -> R,
) -> R {
    with_fleet_enquiries(fuel, |_| {}, f)
}

fn next_input(mailbox: &mut AgentMailbox, fleet: &Fleet) -> (Post, Option<crate::bus::PostDetail>) {
    let root = mailbox.address().who().root().id;
    let run = fleet.log.clone();
    let (done, wait) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(10)).is_err() {
            run.exit_root(root, Cause::Cancelled);
        }
    });
    let next = mailbox.next();
    let _ = done.send(());
    watchdog.join().expect("the input watchdog joins");
    let Next::Take {
        mut offered,
        exchange: _exchange,
    } = next
    else {
        panic!("expected a queued input before timeout");
    };
    single_input(
        offered
            .take(FollowUp::Nothing, vec![], None)
            .unwrap()
            .unwrap()
            .1,
    )
}

fn next_report(mailbox: &mut AgentMailbox, fleet: &Fleet) -> Status<FOValue> {
    match next_input(mailbox, fleet) {
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(crate::bus::PostDetail::Ended { outcome, .. }),
        ) => outcome,
        _ => panic!("expected a helper's report"),
    }
}

fn wait_at_rest(helper: &AgentAddress) {
    let rests = || helper.inspect(|view| !view.working()).unwrap();
    ral_core::test_helper::eventually(Duration::from_secs(10), || rests().then_some(()))
        .expect("the helper rests");
}

/// Calls fail with this reason after the run's writer fails.
fn recording_failure(enquiries: &Dispatch<'_>) -> Reason {
    let recorder = enquiries.body.log.emitter();
    Reason::host(&ExarchFailure::Recording(
        recorder.check_available().unwrap_err().failure(),
    ))
}

/// Hands the parent bytes from a real run's `start` enquiry to `f`.
struct Capture<F, R> {
    f: Option<F>,
    out: Option<R>,
}

impl<F: FnOnce(Marshalled) -> R, R> Host for Capture<F, R> {
    fn surface(&mut self, _val: Surfaced, _scope: &Scope) {}

    fn enquire(&mut self, req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
        let Ok(Request::Agents(AgentsRequest::Start(Start { parent, .. }))) = Request::decode(&req)
        else {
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
        &ral_core::process::SessionScope::default(),
    )
    .expect("an identity engine never disconnects");
    (host.out, report)
}

/// An unknown tag is told the written ones, at its class.
#[test]
fn an_unknown_tag_is_refused_at_its_place_offering_the_written_ones() {
    for (class, offered) in [
        (
            "agents",
            "list start listen message stop dismiss reply read",
        ),
        ("schedules", "list add remove"),
        ("pins", "set clear read list"),
    ] {
        let cause = DecodeFailure::new(DecodeCause::UnknownTag {
            tag: "no-such-tag".into(),
            offered: offered.split(' ').map(Into::into).collect(),
        });
        let word = tag(class, Some(tag("no-such-tag", None)));
        let Err(why) = Request::decode(&word) else {
            panic!("{class} must be refused");
        };
        assert_eq!(why, cause.payload(class));
    }
}

#[test]
fn enquiry_reads_refusals_and_bookings_pay_only_their_class_budget() {
    use crate::record::Control;

    with_enquiries(|enquiries, _agent| {
        let recorder = enquiries.body.log.emitter();
        let _prerequisite = recorder
            .emit(crate::record::Forensic::SystemNote {
                text: "unsynced work".into(),
            })
            .unwrap();
        let start = commits(recorder).len();
        let syncs = recorder.sync_count();
        enquiries
            .ask(Request::Schedules(SchedulesRequest::List))
            .unwrap();
        let recorder = enquiries.body.log.emitter();
        assert_eq!(commits(recorder).len(), start);
        assert_eq!(recorder.sync_count(), syncs);

        enquiries
            .ask(message_req("nobody", "hi"))
            .expect_err("no such helper");
        assert_eq!(enquiries.body.log.emitter().sync_count(), syncs);
        assert!(enquiries.audit().is_none());

        enquiries.ask(add_req("2h", "nightly", "wake")).unwrap();
        assert_eq!(enquiries.body.log.emitter().sync_count(), syncs + 1);
        enquiries.ask(remove_req("nightly")).unwrap();
        let recorder = enquiries.body.log.emitter();
        assert_eq!(recorder.sync_count(), syncs + 2);

        let lines = commits(recorder);
        let [refusal, booking, removal] = &lines[start..] else {
            panic!("expected one line for each attempted act");
        };
        assert!(matches!(refusal.values().as_slice(), [
            Record::Display(ViewEvent::HarnessCall { verb, outcome: Err(_), .. }),
        ] if *verb == EnquiryAction::Message));
        assert!(matches!(booking.values().as_slice(), [
            Record::Control(Control::Scheduled { label, .. }),
            Record::Display(ViewEvent::HarnessCall { verb, outcome: Ok(_), .. }),
        ] if label == "nightly" && *verb == EnquiryAction::Schedule));
        assert!(matches!(removal.values().as_slice(), [
            Record::Control(Control::Unscheduled { label }),
            Record::Display(ViewEvent::HarnessCall { verb, outcome: Ok(_), .. }),
        ] if label == "nightly" && *verb == EnquiryAction::Unschedule));
        recorder.assert_synced_through(removal.number());

        assert_eq!(
            enquiries.audit().as_deref(),
            Some(
                "audit: this call had already armed the wakeup 'nightly'; removed the wakeup \
             'nightly'; that work stands; do not repeat it.\n"
            )
        );
    });
}

fn add_req(after: &str, label: &str, prompt: &str) -> Request {
    Request::Schedules(SchedulesRequest::Add(Add {
        trigger: RequestedTrigger::After(parse_duration(after).expect("a test duration parses")),
        label: label.to_string(),
        prompt: prompt.to_string(),
    }))
}

fn remove_req(label: &str) -> Request {
    Request::Schedules(SchedulesRequest::Remove(label.to_string()))
}

fn reply_req(value: FOValue) -> Request {
    Request::Agents(AgentsRequest::Reply(value))
}

mod agents;
mod config;
mod context;
mod give;
mod mcp;
mod pins;
mod schedules;
#[cfg(unix)]
mod socket;

fn take_seed(mailbox: &mut AgentMailbox, fleet: &Fleet) {
    mailbox
        .address()
        .stage_for_test(SeedKind::Prompt, "test".into())
        .unwrap();
    assert!(matches!(
        next_input(mailbox, fleet),
        (
            Post {
                sender: Sender::Seed(_),
                ..
            },
            _
        )
    ));
}

#[test]
fn schedules_are_listed_oldest_first() {
    with_enquiries(|enquiries, _agent| {
        enquiries.ask(add_req("2h", "z", "wake")).unwrap();
        enquiries.ask(add_req("2h", "a", "wake")).unwrap();
        let rows = enquiries
            .ask(Request::Schedules(SchedulesRequest::List))
            .expect("`list answers the rows");
        let rows: Vec<crate::schedule::ScheduleInfo> = Vec::decode(&rows).expect("schedule rows");
        let labels: Vec<_> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["z", "a"]);
    });
}
