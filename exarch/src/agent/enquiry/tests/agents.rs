//! The agents family: spawn, status reads, Stop and Dismiss.

use super::*;
use crate::agent::fleet::ChildThread;
use crate::agent::gauge::Gauges;
use crate::agent::testkit::{
    helper_of, join_one, replying, scripted, seen, take_job, take_task, torn_down,
};
use crate::failure::AgentFailure;
use crate::record::Control;
use ral_core::data::datum::UnsignedInt;
use ral_core::fact::ProtocolFailure;
use ral_core::process::{CancelCause, SessionScope};
use std::collections::BTreeMap;

pub(super) fn actor_body(fleet: &Fleet, actor: &AgentAddress) -> crate::agent::Body {
    let emitter = fleet.exarchate.emitter(actor.id());
    let commits = commits(&emitter);
    let birth = &commits[0];
    let Record::Control(Control::SessionStarted { started, .. }) = birth.records().first.value()
    else {
        panic!("fixture has a head");
    };
    crate::agent::Body {
        log: AgentLog::born(emitter, fleet.launch.dir(), started, birth, None),
        client: replying(&[]),
        failures: Vec::new(),
        gauges: Gauges::default(),
        nudges: crate::agent::nudge::Nudges::new(true),
    }
}

fn set_enquiries_provider(enquiries: &mut Dispatch<'_>, provider: Arc<Provider>) {
    enquiries
        .owner
        .address()
        .set_model_for_test(provider.selected().clone())
        .unwrap();
    enquiries.body.client = provider;
}

fn start_named(enquiries: &mut Dispatch<'_>, name: &str) -> Result<FOValue, Error> {
    with_parent(enquiries, |enquiries, parent| {
        enquiries.ask(start_req(parent, "go", name))
    })
}

fn awaited(name: &str) -> Request {
    Request::Agents(AgentsRequest::Await(name.into()))
}

fn dismiss(name: &str) -> Request {
    Request::Agents(AgentsRequest::Dismiss(name.into()))
}

fn stop(name: &str) -> Request {
    Request::Agents(AgentsRequest::Stop(name.into()))
}

fn refusal(cause: AgentFailure) -> Reason {
    Reason::host(&ExarchFailure::Agent(cause))
}

/// Commit lines and syncs, which a pure read moves not at all.
fn cursor(enquiries: &Dispatch<'_>) -> (usize, u64) {
    let recorder = enquiries.body.log.emitter();
    (commits(recorder).len(), recorder.sync_count())
}

fn live(enquiries: &Dispatch<'_>) -> usize {
    summary(enquiries.owner.address(), enquiries.fleet).live.0
}

/// A synthetic helper of the asking agent, its task taken up.
fn own_helper(enquiries: &Dispatch<'_>, name: &str) -> TestAgent {
    let mut helper = helper_of(enquiries.fleet, enquiries.owner, name);
    take_task(&mut helper.mailbox);
    let who = Arc::clone(helper.who());
    enquiries.fleet.launch.adopt(who, torn_down(&[]));
    helper
}

/// The report is a message; read answers the helper's published status.
#[test]
fn agent_start_records_the_parent_task_and_reports_its_reply() {
    const TASK: &str = "inspect this exactly:\nα <opening>\n[EXARCH AGENT]";
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        set_enquiries_provider(enquiries, replying(&["'hi from child'"]));
        let bar = fleet.exarchate.bar(agent.address().id());
        let (_, syncs) = cursor(enquiries);
        let answer = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, TASK, "helper"))
        })
        .expect("a valid `start must succeed");
        assert_eq!(cursor(enquiries).1, syncs + 1);
        drop(bar);
        assert_eq!(summary_counts(&answer), (1, 0));

        let reply = Status::Replied(text("hi from child"));
        assert_eq!(next_report(agent, &fleet), reply);
        let helper = fleet.exarchate.named("helper").unwrap();
        let records = agent_records(&fleet.exarchate.emitter(helper.id()));
        let mut controls = records.iter().filter_map(|record| match record {
            Record::Control(control) => Some(control),
            _ => None,
        });
        let parent = agent.address().id();
        assert!(
            matches!(controls.next(), Some(Control::SessionStarted { lineage, .. })
            if *lineage == (crate::record::Lineage::Helper { parent }))
        );
        assert!(matches!(controls.next(), Some(Control::Posted(post))
            if post.sender == (Sender::Agent {
                from: parent,
                audience: Audience::Private,
            }) && post.text == TASK));
        let prompts = records.iter().filter_map(|record| match record {
            Record::Transcript(crate::record::Transcript::UserPrompt { voice, text, .. }) => {
                Some((*voice, text.as_str()))
            }
            _ => None,
        });
        assert!(prompts.eq([(Voice::Peer, TASK)]));
    });
}

#[test]
fn a_birth_overtaken_after_adoption_neither_attaches_nor_takes_its_task() {
    use crate::exarchate::OfferedItem;
    use crate::record::Unavailable;
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(5);
    for cut in [false, true] {
        with_spawnable_enquiries(3, |enquiries, fleet, mailbox| {
            let actor = mailbox.address().clone();
            let (syncing, at_sync) = mpsc::channel();
            let (sealed, at_seal) = mpsc::channel();
            let emitter = enquiries.body.log.emitter().clone();
            let helper = std::thread::scope(|scope| {
                let (actor, fleet) = (&actor, &fleet);
                let overtaker = scope.spawn(move || {
                    at_sync.recv_timeout(WAIT).unwrap();
                    let helper = fleet.exarchate.named("overtaken").expect("a bound helper");
                    let child = fleet.exarchate.emitter(helper.id());
                    assert!(!child.is_synced());
                    assert!(matches!(child.admit(), Err(Unavailable::Ended)));
                    if cut {
                        fleet.exarchate.exit_root(actor.id(), Cause::Cancelled);
                        sealed.send(()).unwrap();
                    } else {
                        assert!(
                            actor
                                .as_owner()
                                .dismiss(helper.id(), |accepted| {
                                    assert!(accepted);
                                    // The parked sync resumes only once this line is written.
                                    sealed.send(()).unwrap();
                                    crate::record::Forensic::SystemNote {
                                        text: "dismiss parked helper".into(),
                                    }
                                    .into()
                                })
                                .unwrap()
                        );
                    }
                    helper
                });
                with_parent(enquiries, |enquiries, parent| {
                    emitter.before_sync(move || {
                        syncing.send(()).unwrap();
                        at_seal.recv_timeout(WAIT).unwrap();
                        Ok(())
                    });
                    assert!(
                        enquiries
                            .ask(start_req(parent, "never offered", "overtaken"))
                            .is_err()
                    );
                });
                overtaker.join().unwrap()
            });
            let id = helper.id();
            assert!(helper.home().is_cancelled());
            assert_eq!(fleet.exarchate.closed_at(id).is_some(), !cut);
            assert!(
                !fleet.unjoined(Some(actor.id())).is_empty(),
                "the parked thread was adopted"
            );
            assert_eq!(join_one(&fleet, id), [] as [String; 0]);
            let mut offered = mailbox.drain().unwrap();
            if !cut {
                assert!(
                    matches!(offered.front(), Some(OfferedItem::Join(joined)) if *joined == id)
                );
                assert_eq!(offered.join().unwrap(), Some(id));
            }
            assert!(offered.front().is_none(), "no duplicate Join or report");
            let (writes, vitals) = seen(&fleet.exarchate, id).expect("its death is told");
            assert!(vitals.gone.is_some());
            assert_eq!(writes, 1, "one death, and no birth before it");
            assert!(
                !agent_records(&fleet.exarchate.emitter(id))
                    .iter()
                    .any(|row| matches!(row, Record::Control(Control::Taken { .. })))
            );
        });
    }
}

/// `await` under a scope that is over: the helper still owes, so it waits.
fn assert_waits(enquiries: &mut Dispatch<'_>) {
    let over = SessionScope::default().child();
    over.cancel(CancelCause::Interrupted);
    let error = enquiries.ask_under(awaited("helper"), &over).unwrap_err();
    let cause = AgentFailure::OverFirst(CancelCause::Interrupted);
    assert_eq!(error.reason, refusal(cause));
}

#[test]
fn await_answers_a_reply_until_a_follow_up_works_and_after_the_helper_ends() {
    with_enquiries(|enquiries, agent| {
        let mut helper = own_helper(enquiries, "helper");
        let reply = Status::Replied(text("hi from child"));
        let assert_answers = |enquiries: &mut Dispatch<'_>| {
            // The first takes the notice; the second writes nothing.
            let _ = enquiries.ask(awaited("helper")).unwrap();
            let before = cursor(enquiries);
            let answer = enquiries.ask(awaited("helper")).unwrap();
            assert_eq!(str_field(&answer, "name"), Some("helper"));
            assert_eq!(str_field(&answer, "reply"), Some("hi from child"));
            assert_eq!(cursor(enquiries), before);
        };
        assert_waits(enquiries);
        helper.mailbox.deliver_report(reply.clone()).unwrap();
        assert_answers(enquiries);
        post(agent, helper.mailbox.address(), "follow up");
        assert_waits(enquiries);
        take_task(&mut helper.mailbox);
        helper.mailbox.deliver_report(reply).unwrap();
        helper.mailbox.close(Cause::Ended, None).unwrap();
        drop(helper);
        assert!(enquiries.fleet.exarchate.named("helper").is_err());
        assert_answers(enquiries);
    });
}

#[test]
fn await_gives_the_value_of_the_post_that_answered() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let post = "exarch-board `post-value [as: `private, text: ##'@exarch'##, value: 'seven']";
        let script = Script::new()
            .then(Reply::tool_calls(vec![ral_call("p", post)]))
            .then(Reply::text("done"));
        set_enquiries_provider(enquiries, scripted("test-model", script));
        start_named(enquiries, "helper").unwrap();
        let _notice = next_input(agent, &fleet);
        assert_eq!(next_report(agent, &fleet), Status::Replied(text("seven")));
        let answer = enquiries.ask(awaited("helper")).unwrap();
        assert_eq!(str_field(&answer, "reply"), Some("seven"));
    });
}

/// A status which is no reply is refused by its own cause; a helper's refusal
/// arrives as it was written.
#[test]
fn await_refuses_each_status_that_is_no_reply() {
    use ral_core::protocol::Fault;

    let original = Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_context("original host context")
    .with_hint("first")
    .with_hint("second");
    let stream_ended =
        crate::provider::ProviderError::stream_ended_without_end("test-service", "test-model");
    with_spawnable_enquiries(3, |enquiries, fleet, _| {
        let helper = own_helper(enquiries, "helper");
        let name = || "helper".to_string();
        assert_waits(enquiries);
        for cause in [
            Cause::NoReply,
            stream_ended.to_cause(),
            Cause::Panicked("private lifecycle panic evidence".into()),
            Cause::disconnected(&crate::agent::testkit::dropped()),
        ] {
            helper
                .mailbox
                .deliver_report(Status::Failed(cause.clone()))
                .unwrap();
            let error = enquiries.ask(awaited("helper")).unwrap_err();
            let cause = Box::new(cause);
            let failed = AgentFailure::ReplyFailed {
                name: name(),
                cause,
            };
            assert_eq!(error.reason, refusal(failed));
            assert_eq!(error.hints(), []);
        }
        let refused = Cause::Refused(Fault::from(original.clone()));
        helper
            .mailbox
            .deliver_report(Status::Failed(refused))
            .unwrap();
        let error = enquiries.ask(awaited("helper")).unwrap_err();
        assert_eq!(error.reason, original.reason);
        assert_eq!(error.context(), original.context());
        assert_eq!(error.hints(), original.hints());

        helper.mailbox.deliver_report(Status::Stopped).unwrap();
        let error = enquiries.ask(awaited("helper")).unwrap_err();
        assert_eq!(error.reason, refusal(AgentFailure::ReplyStopped(name())));
        assert!(error.plain().contains("hint: tag it in a private post"));

        let grandchild = helper_of(&fleet, &helper.mailbox, "grandchild");
        grandchild
            .mailbox
            .deliver_report(Status::Replied(text("not yours")))
            .unwrap();
        let error = enquiries.ask(awaited("grandchild")).unwrap_err();
        assert_eq!(
            error.reason,
            refusal(AgentFailure::NotOwned("grandchild".into()))
        );
        assert!(error.plain().contains("hears only your own helpers"));
    });
}

#[test]
fn inherit_is_the_parents_provider_and_a_role_the_bound_one() {
    let provider = |model: &str, reply: &str| {
        let call = ral_call("answer", &format!("exarch-agents `reply '{reply}'"));
        let script = Script::new().then(Reply::tool_calls(vec![call]));
        Arc::new(Provider::scripted(model, script))
    };
    let roles = BTreeMap::from([("cheap".to_string(), provider("role-model", "bound"))]);
    with_fleet_enquiries(
        3,
        |launch| launch.policy.roles = crate::provider::roles::Roles(roles),
        |enquiries, fleet, root| {
            set_enquiries_provider(enquiries, provider("actor-model", "inherited"));
            for (name, model, expected) in [
                ("inherited", Selection::Inherit, "actor-model"),
                ("bound", Selection::Role("cheap".into()), "role-model"),
            ] {
                let spec = Spec {
                    model,
                    ..spec("go", name)
                };
                with_parent(enquiries, |enquiries, parent| {
                    enquiries.ask(start(parent, spec))
                })
                .unwrap();
                let child = fleet.exarchate.named(name).unwrap();
                let model = child.inspect(|view| view.selected().model.clone());
                assert_eq!(model.unwrap(), expected);
                assert_eq!(next_report(root, &fleet), Status::Replied(text(name)));
            }
            let spec = Spec {
                model: Selection::Role("other".into()),
                ..spec("go", "unbound")
            };
            let parent = crate::boot::test_shell().marshal(&ral_core::SpawnGrant::Inherit);
            let error = enquiries.ask(start(parent, spec)).unwrap_err();
            let unknown = AgentFailure::UnknownProviderRole {
                name: "other".into(),
                offered: vec!["cheap".into()],
            };
            assert_eq!(error.reason, refusal(unknown));
            assert_eq!(error.context(), Some("exarch-agents `start"));
            assert_eq!(live(enquiries), 2);
        },
    );
}

#[test]
fn agent_start_refuses_at_zero_fuel_with_the_exhaustion_text() {
    with_spawnable_enquiries(0, |enquiries, _, _| {
        let why = start_named(enquiries, "helper").unwrap_err();
        for part in ["no spawn fuel remains", "Fuel bounds how deep"] {
            assert!(why.describe().contains(part), "{}", why.describe());
        }
        assert_eq!(live(enquiries), 0);
    });
}

/// Siblings all start off the same fuel, one less than their parent's, which
/// is never debited; a name borne or malformed starts none.
#[test]
fn fuel_bounds_depth_not_fanout() {
    with_spawnable_enquiries(1, |enquiries, fleet, agent| {
        set_enquiries_provider(enquiries, replying(&["'a'", "'b'"]));
        for (started, name) in [(1, "t1"), (2, "t2")] {
            let answer = start_named(enquiries, name).unwrap();
            assert_eq!(summary_counts(&answer).0, started);
            assert_eq!(fleet.exarchate.named(name).unwrap().who().fuel, 0);
        }
        assert_eq!(enquiries.owner.address().who().fuel, 1);
        for (name, says) in [
            ("t1", "already bears the name 't1'"),
            ("help/er", "ASCII letters"),
        ] {
            let why = start_named(enquiries, name).unwrap_err();
            assert!(why.describe().contains(says), "{}", why.describe());
        }
        let mut names: Vec<_> = listed(enquiries).into_iter().map(|row| row.name).collect();
        names.sort_unstable();
        assert_eq!(names, ["exarch", "t1", "t2"]);
        for _ in 0..2 {
            assert!(matches!(next_report(agent, &fleet), Status::Replied(_)));
        }
    });
}

/// Collect enquiry outcomes in the order recorded by the parent.
fn outcomes(enquiries: &Dispatch<'_>) -> Vec<Result<String, String>> {
    agent_records(enquiries.body.log.emitter())
        .into_iter()
        .filter_map(|record| match record {
            Record::Display(ViewEvent::HarnessCall { outcome, .. }) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn stop_scopes_to_descendants_without_ending_their_lives_or_helpers() {
    with_spawnable_enquiries(3, |_, fleet, root| {
        let mid = helper_of(&fleet, root, "mid");
        let mut grandchild = helper_of(&fleet, &mid.mailbox, "grandchild");
        let sibling = helper_of(&fleet, root, "sibling");
        let great_grandchild = helper_of(&fleet, &grandchild.mailbox, "great-grandchild");
        let mut body = actor_body(&fleet, &mid);
        let mut enquiries = Dispatch::new(&mut body, &mid.mailbox, &fleet, false);
        for outside in ["exarch", "sibling", "mid"] {
            let error = enquiries.ask(stop(outside)).unwrap_err();
            assert_eq!(
                error.reason,
                refusal(AgentFailure::NotDescendant(outside.into()))
            );
        }
        let stop_grandchild = |enquiries: &mut Dispatch<'_>, says: Result<&str, &str>| {
            let (lines, syncs) = cursor(enquiries);
            enquiries.ask(stop("grandchild")).unwrap();
            assert_eq!(cursor(enquiries), (lines + 1, syncs));
            let commits = commits(enquiries.body.log.emitter());
            assert!(matches!(commits[lines].values().as_slice(), [
                Record::Display(ViewEvent::HarnessCall { verb, outcome, .. }),
            ] if *verb == EnquiryAction::Stop
                && outcome.as_ref().map(String::as_str).map_err(String::as_str) == says));
        };
        stop_grandchild(
            &mut enquiries,
            Err("it has quiesced, or does what the person asked"),
        );
        assert!(enquiries.audit().is_none());
        let (_, exchange) = take_job(&mut grandchild.mailbox).expect("its task");
        grandchild.say("human follow-up").unwrap();
        stop_grandchild(
            &mut enquiries,
            Ok("its current job is cancelled; its own agents work on"),
        );
        let audit = enquiries.audit().unwrap();
        assert!(
            audit.contains("requested a stop for agent 'grandchild'"),
            "{audit}"
        );
        assert!(exchange.is_cancelled());
        assert_eq!(grandchild.queued(), ["human follow-up"]);
        for spared in [
            root.address(),
            &mid,
            &sibling,
            &grandchild,
            &great_grandchild,
        ] {
            assert!(spared.is_live());
        }
    });
}

#[test]
fn a_stop_that_cannot_append_its_row_cuts_the_exarchate_without_an_act() {
    with_enquiries(|enquiries, root| {
        let mut child = helper_of(enquiries.fleet, root, "helper");
        let (_, exchange) = take_job(&mut child.mailbox).unwrap();
        let dir = enquiries.fleet.launch.dir().clone();
        let before = (
            cursor(enquiries).1,
            dir.read(crate::record::RECORD).unwrap(),
        );
        enquiries.body.log.emitter().fail_after(0);
        let error = enquiries.ask(stop("helper")).unwrap_err();
        assert_eq!(error.reason, recording_failure(enquiries));
        assert!(exchange.is_cancelled(), "writer failure cuts the exarchate");
        assert!(enquiries.audit().is_none());
        let after = (
            enquiries.body.log.emitter().sync_count(),
            dir.read(crate::record::RECORD).unwrap(),
        );
        assert_eq!(after, before);
    });
}

/// Dismiss ends the asker's own helper only, and claims an act only
/// where the helper was still open.
#[test]
fn dismiss_ends_an_own_helper_only() {
    with_spawnable_enquiries(3, |enquiries, fleet, _| {
        let helper = helper_of(&fleet, enquiries.owner, "helper");
        let grandchild = helper_of(&fleet, &helper.mailbox, "grandchild");
        let handle = (*helper).clone();
        let joined = ChildThread::new(std::thread::spawn(move || {
            let ended = || (!helper.is_live()).then_some(());
            ral_core::test_helper::eventually(Duration::from_secs(10), ended)
                .expect("the helper is ended");
            vec!["helper's teardown failure".into()]
        }));
        fleet.launch.adopt(Arc::clone(handle.who()), joined);

        let error = enquiries.ask(dismiss("grandchild")).unwrap_err();
        assert_eq!(
            error.reason,
            refusal(AgentFailure::NotOwned("grandchild".into()))
        );
        assert!(
            error
                .plain()
                .contains("dismiss only an agent you started; its parent may dismiss it")
        );
        assert!(handle.is_live() && grandchild.is_live());

        let (_, syncs) = cursor(enquiries);
        enquiries.ask(dismiss("helper")).unwrap();
        assert_eq!(cursor(enquiries).1, syncs + 1);
        let failures = join_one(&fleet, handle.id());
        assert_eq!(failures, ["helper's teardown failure"]);
        assert!(!handle.is_live() && !grandchild.is_live());
        assert!(enquiries.fleet.exarchate.named("helper").is_err());
        let audit = enquiries.audit();

        let (_, syncs) = cursor(enquiries);
        enquiries.ask(dismiss("helper")).unwrap();
        assert_eq!(cursor(enquiries).1, syncs);
        assert_eq!(enquiries.audit(), audit);
        assert_eq!(
            outcomes(enquiries)[1..],
            [Ok(String::new()), Err("it had already ended".into())]
        );
    });
}

#[test]
fn a_post_is_answered_and_read_back_by_those_who_may() {
    with_spawnable_enquiries(3, |_, fleet, root| {
        let mid = helper_of(&fleet, root, "mid");
        let other = helper_of(&fleet, root, "other");
        let mut body = actor_body(&fleet, &mid);
        let mut enquiries = Dispatch::new(&mut body, &mid.mailbox, &fleet, false);
        let posted = enquiries.ask(post_req("exarch", "#Parser hi")).unwrap();
        let to = text("exarch");
        assert_eq!(posted.field("to"), Some(&vec![to].encode()));
        let why = enquiries.ask(post_req("nobody", "hi")).unwrap_err();
        assert!(why.describe().contains("there are exarch, mid, other"));
        let browse = Request::Board(BoardRequest::Browse(Browse {
            of: Of::Tag("#PARSER".into()),
            from: Page::Newest,
        }));
        let rows = enquiries.ask(browse).unwrap();
        assert_eq!(Vec::<FOValue>::decode(&rows).unwrap().len(), 1);
        let read = || Request::Board(BoardRequest::Read(UnsignedInt(1)));
        let post = enquiries.ask(read()).unwrap();
        assert_eq!(str_field(&post, "text"), Some("@exarch #Parser hi"));
        let mut body = actor_body(&fleet, &other);
        let mut hidden = Dispatch::new(&mut body, &other.mailbox, &fleet, false);
        let why = hidden.ask(read()).unwrap_err();
        assert!(why.describe().contains("no post 1 that you may read"));
        // What a `guard`'s release asks after a Stop.
        let stopped = SessionScope::default().child();
        stopped.cancel(CancelCause::Interrupted);
        let released = post_req("exarch", "done");
        assert!(hidden.ask_under(released, &stopped).is_ok());
    });
}

#[test]
fn a_dismissed_helper_lets_go_of_its_name() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        set_enquiries_provider(enquiries, replying(&["'one'", "'two'"]));
        start_named(enquiries, "helper").unwrap();
        assert_eq!(next_report(agent, &fleet), Status::Replied(text("one")));
        let old = fleet.exarchate.named("helper").unwrap();
        wait_quiesced(&old);
        enquiries.ask(dismiss("helper")).unwrap();
        assert!(!old.is_live());
        assert!(
            fleet.exarchate.named("helper").is_err(),
            "dismiss returns only after the name is released"
        );
        start_named(enquiries, "helper").unwrap();
        let newest = fleet.exarchate.named("helper").unwrap();
        assert_ne!(old.id(), newest.id());
        assert_eq!(join_one(&fleet, old.id()), [] as [String; 0]);
        let Next::Command { mut offered, .. } = agent.next() else {
            panic!("the dismissed helper's join precedes the new helper's report");
        };
        assert_eq!(offered.join().unwrap(), Some(old.id()));
        drop(offered);
        assert_eq!(next_report(agent, &fleet), Status::Replied(text("two")));
        wait_quiesced(&newest);
        let answer = enquiries.ask(awaited("helper")).unwrap();
        assert_eq!(str_field(&answer, "reply"), Some("two"));
    });
}

#[test]
fn a_worker_of_the_shell_before_a_clear_starts_nothing() {
    with_spawnable_enquiries(3, |enquiries, fleet, mailbox| {
        let worker = mailbox.address().worker(0);
        // A rebind begins a generation as a clear does.
        mailbox
            .rebound(String::new(), &mut enquiries.body.log)
            .unwrap();
        with_parent(enquiries, |enquiries, parent| {
            let spec = spec("go", "late");
            let asked = AgentsRequest::Start(Start { spec, parent });
            let before = fleet.exarchate.written().unwrap();
            let by = crate::agent::enquiry::Asker {
                fleet: &fleet,
                actor: &worker,
                turn: Some(&*enquiries.body),
                within: &SessionScope::default(),
            };
            let (answer, act) = super::super::agents::answer(by, asked);
            assert!(answer.is_err() && act.is_none());
            assert_eq!(fleet.exarchate.written().unwrap(), before);
        });
        assert!(fleet.unjoined(Some(worker.id())).is_empty());
    });
}

/// A reply is paid as it is said, its act and status on one line, and a headless run takes one.
#[test]
fn reply_is_paid_where_it_is_said() {
    with_enquiries(|enquiries, agent| {
        take_seed(agent, enquiries.fleet);
        let (start, _) = cursor(enquiries);
        enquiries.ask(reply_req(text("first"))).unwrap();
        let line = &commits(enquiries.body.log.emitter())[start];
        assert!(matches!(line.values().as_slice(), [
            Record::Display(ViewEvent::HarnessCall { verb, subject: None, outcome: Ok(said) }),
            Record::Control(Control::Status { status: Status::Replied(value) }),
        ] if *verb == EnquiryAction::Reply && said == "first" && *value == text("first")));
        let refused = enquiries.ask(reply_req(text("second"))).unwrap_err();
        let why = crate::failure::reason(&refused);
        assert!(why.contains("you have replied already"), "{why}");
    });
}

#[test]
fn reply_refuses_a_poisoned_exarchate() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    with_enquiries(|enquiries, agent| {
        let poison = || {
            agent
                .address()
                .inspect(|_| panic!("panic under the exarchate's lock"))
        };
        assert!(catch_unwind(AssertUnwindSafe(poison)).is_err());
        let error = enquiries.ask(reply_req(text("not staged"))).unwrap_err();
        assert_eq!(error.reason, recording_failure(enquiries));
    });
}
