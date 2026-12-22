//! The agents family: spawn, status reads, Stop and Dismiss.

use super::*;
use crate::agent::gauge::Gauges;
use crate::agent::nursery::{Joined, Nursery, Teardown};
use crate::agent::testkit::{TestAgentSpec, take_job, test_agent};
use crate::bus::Extra;
use crate::record::Commit;
use crate::record::{Post, Sender};
use std::collections::BTreeMap;

fn actor_body(fleet: &Fleet, actor: &AgentAddress) -> crate::agent::Body {
    let seam = fleet.log.emitter(actor.id());
    let commits = commits(&seam);
    let birth = &commits[0];
    let Record::Control(crate::record::Control::SessionStarted { started, .. }) =
        birth.records().first.value()
    else {
        panic!("fixture has a head");
    };
    crate::agent::Body {
        log: AgentLog::born(seam, fleet.launch.run_dir(), started, birth, None),
        client: Arc::new(Provider::scripted("test-model", Script::new())),
        nursery: Nursery::default(),
        reply: None,
        failures: Vec::new(),
        pins: BTreeMap::default(),
        schedules: crate::schedule::ScheduleRegistry::new(),
        gauges: Gauges::default(),
        nudges: crate::agent::nudge::Nudges::new(true),
    }
}

fn set_enquiries_provider(enquiries: &mut Dispatch<'_>, provider: Arc<Provider>) {
    enquiries
        .address
        .set_model_for_test(provider.selected().clone())
        .unwrap();
    enquiries.body.client = provider;
}

/// The report is a message; read answers the helper's published status.
#[test]
fn agent_start_records_the_parent_task_and_reports_its_reply() {
    const TASK: &str = "inspect this exactly:\nα <opening>\n[EXARCH AGENT]";
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "r1",
                "exarch-agents `reply 'hi from child'",
            )])),
        ));
        set_enquiries_provider(enquiries, provider);

        let hold = fleet.log.try_hold().expect("the fixture is idle");
        let syncs = enquiries.body.log.seam().sync_count();
        let answer = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, TASK, "helper"))
        })
        .expect("a valid `start must succeed");
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs + 1);
        drop(hold);

        let (live, _) = summary_counts(&answer);
        assert_eq!(live, 1, "the child is the one other agent alive");

        match next_input(agent, &fleet) {
            (
                Post {
                    sender: Sender::Report { .. },
                    ..
                },
                Some(Extra::Ended {
                    outcome: Status::Replied(value),
                    ..
                }),
            ) => {
                assert_eq!(value, text("hi from child"));
            }
            _ => panic!("the helper must report its reply to its parent"),
        }
        let helper = fleet.registry.resolve("helper").unwrap();
        let records = agent_records(&fleet.log.emitter(helper.id()));
        let controls: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Control(control) => Some(control),
                _ => None,
            })
            .collect();
        assert!(matches!(&controls[..2], [
            crate::record::Control::SessionStarted { lineage, .. },
            crate::record::Control::Posted(post),
        ] if *lineage == (crate::record::Lineage::Helper { parent: agent.address().id() })
            && post.sender == (crate::record::Sender::Agent { from: agent.address().id() })
            && post.text == TASK));
        let prompts: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Transcript(crate::record::Transcript::UserPrompt {
                    voice, text, ..
                }) => Some((*voice, text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(prompts, [(Voice::Peer, TASK)]);
        let answer = enquiries
            .ask(Request::Agents(Agents::Read("helper".into())))
            .expect("a descendant that has replied must answer its reply");
        assert_eq!(str_field(&answer, "name"), Some("helper"));
        assert_eq!(str_field(&answer, "reply"), Some("hi from child"));
    });
}

#[test]
fn a_birth_overtaken_after_adoption_neither_attaches_nor_takes_its_task() {
    use crate::bus::Unit;
    use crate::record::{Control, Unavailable};
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(5);
    for cut in [false, true] {
        with_spawnable_enquiries(3, |enquiries, fleet, mailbox| {
            let feed = fleet.take_feed().unwrap();
            let actor = mailbox.address().clone();
            let (syncing, at_sync) = mpsc::channel();
            let (sealed, at_seal) = mpsc::channel();
            let seam = enquiries.body.log.seam().clone();
            let helper = std::thread::scope(|scope| {
                let (actor, fleet) = (&actor, &fleet);
                let overtaker = scope.spawn(move || {
                    at_sync.recv_timeout(WAIT).unwrap();
                    let helper = fleet.registry.resolve("overtaken").expect("a bound helper");
                    let child = fleet.log.emitter(helper.id());
                    assert!(!child.is_synced());
                    assert!(matches!(
                        child.admit(helper.scope_node()),
                        Err(Unavailable::Ended)
                    ));
                    if cut {
                        fleet.registry.exit_root(actor.id(), Cause::Cancelled);
                        sealed.send(()).unwrap();
                    } else {
                        assert!(
                            actor
                                .dismiss(&helper, |accepted| {
                                    assert!(accepted);
                                    // The parked sync resumes only once this line is written.
                                    sealed.send(()).unwrap();
                                    NonEmpty::one(
                                        Forensic::SystemNote {
                                            text: "dismiss parked helper".into(),
                                        }
                                        .into(),
                                    )
                                })
                                .unwrap()
                        );
                    }
                    helper
                });
                with_parent(enquiries, |enquiries, parent| {
                    seam.before_sync(move || {
                        syncing.send(()).unwrap();
                        at_seal.recv_timeout(WAIT).unwrap();
                        Ok(())
                    });
                    assert!(
                        enquiries
                            .ask(start_req(parent, "never lent", "overtaken"))
                            .is_err()
                    );
                });
                overtaker.join().unwrap()
            });
            let id = helper.id();
            assert!(helper.home().is_cancelled());
            assert_eq!(fleet.log.closed_at(id).is_some(), !cut);
            assert!(
                enquiries.body.nursery.holds(id),
                "the parked thread was adopted"
            );
            let mut hand = mailbox.drain();
            if !cut {
                assert!(matches!(hand.front(), Some(Unit::Join(joined)) if *joined == id));
                assert_eq!(hand.join().unwrap(), Some(id));
            }
            assert!(hand.front().is_none(), "no duplicate Join or report");
            assert_eq!(enquiries.body.nursery.join(id), [] as [String; 0]);
            let events = feed.rx().drain_pending();
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, Signal::Born(born, _) if *born == id))
            );
            assert_eq!(events.iter().filter(|event| matches!(event, Signal::Transient(dead, Transient::Died { .. }) if *dead == id)).count(), 1);
            assert!(
                !agent_records(&fleet.log.emitter(id))
                    .iter()
                    .any(|row| matches!(row, Record::Control(Control::Taken { .. })))
            );
        });
    }
}

fn adopt_synthetic(enquiries: &mut Dispatch<'_>, helper: &TestAgent) {
    let thread = Joined::new(std::thread::spawn(|| Teardown {
        failures: Vec::new(),
    }));
    enquiries.body.nursery.adopt((**helper).clone(), thread);
}

#[test]
fn read_answers_the_published_reply_even_after_the_helper_ends() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let mut child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", agent.address(), agent.home().child()),
        )
        .unwrap();
        crate::agent::testkit::take_task(&mut child.mailbox);
        adopt_synthetic(enquiries, &child);
        child
            .deliver_report(Status::Replied(text("hi from child")))
            .unwrap();
        for ended in [false, true] {
            if ended {
                child.close(Cause::Ended, None).unwrap();
            }
            let answer = enquiries
                .ask(Request::Agents(Agents::Read("helper".into())))
                .unwrap();
            assert_eq!(str_field(&answer, "name"), Some("helper"));
            assert_eq!(str_field(&answer, "reply"), Some("hi from child"));
        }
        drop(child);
        assert!(fleet.registry.resolve("helper").is_none());
        assert_eq!(
            str_field(
                &enquiries
                    .ask(Request::Agents(Agents::Read("helper".into())))
                    .unwrap(),
                "reply"
            ),
            Some("hi from child")
        );
    });
}

#[test]
fn read_distinguishes_working_failed_stopped_and_unowned_helpers() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let mut child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", agent.address(), agent.home().child()),
        )
        .unwrap();
        crate::agent::testkit::take_task(&mut child.mailbox);
        adopt_synthetic(enquiries, &child);
        let grandchild = test_agent(
            &fleet,
            TestAgentSpec::child("grandchild", &child, child.mailbox.home().child()),
        )
        .unwrap();
        grandchild
            .deliver_report(Status::Replied(text("not yours")))
            .unwrap();
        assert!(
            enquiries
                .agent_read("helper".into())
                .unwrap_err()
                .describe()
                .contains("still working")
        );
        let error = enquiries.agent_read("grandchild".into()).unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Agent(
                crate::failure::AgentFailure::NotOwned("grandchild".into())
            ))
        );
        assert!(error.plain().contains("reads only your own helpers"));
        child
            .deliver_report(Status::Failed(Cause::Connection(
                ral_core::fact::ConnectionFailure::Closed(
                    ral_core::fact::ConnectionClosed::TransportDropped,
                ),
            )))
            .unwrap();
        assert_eq!(
            enquiries.agent_read("helper".into()).unwrap_err().reason,
            Reason::host(&ExarchFailure::Agent(
                crate::failure::AgentFailure::ReplyFailed {
                    name: "helper".into(),
                    cause: Box::new(Cause::Connection(
                        ral_core::fact::ConnectionFailure::Closed(
                            ral_core::fact::ConnectionClosed::TransportDropped,
                        ),
                    )),
                },
            ))
        );
        child.deliver_report(Status::Stopped).unwrap();
        let error = enquiries.agent_read("helper".into()).unwrap_err();
        assert!(error.describe().contains("stopped without a reply to read"));
        assert!(!error.describe().contains("message it to continue"));
        assert!(error.plain().contains("hint: message it to continue"));

        let silent = test_agent(
            &fleet,
            TestAgentSpec::child("silent", agent.address(), agent.home().child()),
        )
        .unwrap();
        adopt_synthetic(enquiries, &silent);
        fleet.registry.exit_root(agent.address().id(), Cause::Ended);
        assert!(
            enquiries
                .agent_read("silent".into())
                .unwrap_err()
                .describe()
                .contains("has no reply to read")
        );
    });
}

#[test]
fn read_refuses_an_old_reply_while_a_follow_up_is_working() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let mut child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", agent.address(), agent.home().child()),
        )
        .unwrap();
        crate::agent::testkit::take_task(&mut child.mailbox);
        adopt_synthetic(enquiries, &child);
        child
            .deliver_report(Status::Replied(text("old answer")))
            .unwrap();
        let cursor = |enquiries: &Dispatch<'_>| {
            let recorder = enquiries.body.log.seam();
            (commits(recorder).len(), recorder.sync_count())
        };
        let before = cursor(enquiries);
        let answer = enquiries
            .ask(Request::Agents(Agents::Read("helper".into())))
            .unwrap();
        assert_eq!(str_field(&answer, "reply"), Some("old answer"));
        assert_eq!(cursor(enquiries), before);
        post_message(agent.address(), &child, "follow up");
        let after_message = cursor(enquiries);
        assert_eq!(after_message, (before.0 + 1, before.1 + 1));
        assert!(
            enquiries
                .agent_read("helper".into())
                .unwrap_err()
                .describe()
                .contains("still working")
        );
        assert_eq!(cursor(enquiries), after_message);
    });
}

/// The state *is* the answer, not a receipt about the child just started:
/// the roster a spawn answers with carries a sibling that spawn never
/// touched, so nothing has to ask again to see what the fleet now is.
#[test]
fn start_answers_the_fleets_state_not_a_receipt() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        set_enquiries_provider(
            enquiries,
            Arc::new(Provider::scripted(
                "test-model",
                Script::new().then(Reply::tool_calls(vec![ral_call(
                    "r1",
                    "exarch-agents `reply 'a'",
                )])),
            )),
        );
        // Held for the whole test, and with no worker behind it, so it never
        // settles out from under the assertion below.
        let sibling = crate::agent::testkit::TestAgentSpec::child(
            "already-there",
            enquiries.address,
            agent.home().child(),
        );
        let _already_there = crate::agent::testkit::test_agent(&fleet, sibling)
            .expect("a fresh child of a live parent");

        let (live, _) = summary_counts(
            &with_parent(enquiries, |enquiries, parent| {
                enquiries.ask(start_req(parent, "go", "helper"))
            })
            .expect("the spawn must succeed"),
        );
        assert_eq!(
            live, 2,
            "the spawn counts the fleet's state, the sibling it did not start included"
        );
        let rows = listed(enquiries);
        let mut names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            vec!["already-there", "helper", "main"],
            "and `list names them, the reader among them"
        );

        assert!(matches!(
            next_input(agent, &fleet),
            (
                Post {
                    sender: Sender::Report { .. },
                    ..
                },
                Some(Extra::Ended {
                    outcome: Status::Replied(_),
                    ..
                })
            )
        ));
    });
}

/// A helper runs the parent's script for `Inherit`, or the named role's script.
#[test]
fn inherit_is_the_parents_provider_and_a_role_the_bound_one() {
    let replies = |name| {
        Script::new().then(Reply::tool_calls(vec![ral_call(
            "answer",
            &format!("exarch-agents `reply '{name}'"),
        )]))
    };
    let bound = Arc::new(Provider::scripted("role-model", replies("bound")));
    let roles = crate::provider::roles::Roles(std::collections::BTreeMap::from([(
        "cheap".to_string(),
        bound,
    )]));
    with_fleet_enquiries(
        3,
        |launch| launch.policy.roles = roles,
        |enquiries, fleet, root| {
            set_enquiries_provider(
                enquiries,
                Arc::new(Provider::scripted("actor-model", replies("inherited"))),
            );
            for (name, model, expected) in [
                ("inherited", Selection::Inherit, "actor-model"),
                ("bound", Selection::Role("cheap".into()), "role-model"),
            ] {
                with_parent(enquiries, |enquiries, parent| {
                    enquiries.ask(start(
                        parent,
                        Spec {
                            model,
                            ..spec("go", name)
                        },
                    ))
                })
                .unwrap();
                let child = fleet.registry.resolve(name).unwrap();
                assert_eq!(
                    child.inspect(|view| view.selected().model.clone()).unwrap(),
                    expected
                );
                assert!(
                    matches!(next_input(root, &fleet), (Post { sender: Sender::Report { .. }, .. }, Some(Extra::Ended { outcome: Status::Replied(reply), .. })) if reply == text(name))
                );
            }
        },
    );
}

/// An unbound role is refused before child construction.
#[test]
fn a_refused_role_never_registers_a_child() {
    let bound = Arc::new(Provider::scripted("role-model", Script::new()));
    for (roles, offered) in [
        (std::collections::BTreeMap::new(), vec![]),
        (
            std::collections::BTreeMap::from([("cheap".to_owned(), bound)]),
            vec!["cheap".into()],
        ),
    ] {
        with_fleet_enquiries(
            3,
            |launch| launch.policy.roles = crate::provider::roles::Roles(roles),
            |enquiries, _, _agent| {
                let err = enquiries
                    .ask(start(
                        crate::boot::test_shell().marshal(&ral_core::SpawnGrant::Inherit),
                        Spec {
                            model: Selection::Role("other".into()),
                            ..spec("go", "helper")
                        },
                    ))
                    .expect_err("an unbound role must be refused");
                assert_eq!(
                    err.reason,
                    Reason::host(&ExarchFailure::Agent(
                        crate::failure::AgentFailure::UnknownProviderRole {
                            name: "other".into(),
                            offered
                        }
                    ))
                );
                assert_eq!(err.context(), Some("exarch-agents `start"));
                assert_eq!(err.hints(), []);
                assert_eq!(
                    summary(enquiries.address, enquiries.fleet).live,
                    0,
                    "a refused role must never register a child"
                );
            },
        );
    }
}

#[test]
fn agent_start_refuses_at_zero_fuel_with_the_exhaustion_text() {
    with_spawnable_enquiries(0, |enquiries, _fleet, _agent| {
        let err = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "hi", "helper"))
        });
        let err = err.expect_err("zero fuel must refuse");
        assert!(
            err.describe().contains("no spawn fuel remains"),
            "got: {}",
            err.describe()
        );
        assert!(
            err.describe().contains("Fuel bounds how deep"),
            "must state that fuel bounds depth, not fan-out, got: {}",
            err.describe()
        );
    });
}

/// A name collision is refused before child construction.
#[test]
fn agent_start_refuses_a_name_already_borne_by_a_live_agent() {
    with_spawnable_enquiries(3, |enquiries, _fleet, _agent| {
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "r1",
                "exarch-agents `reply 'a'",
            )])),
        ));
        set_enquiries_provider(enquiries, provider);

        let answer = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "helper"))
        });
        assert!(answer.is_ok(), "the first spawn must succeed");

        let err = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go again", "helper"))
        });
        let err = err.expect_err("a second spawn naming a live agent must be refused");
        assert!(
            err.describe().contains("already bears the name 'helper'"),
            "got: {}",
            err.describe()
        );
        assert_eq!(
            summary(enquiries.address, enquiries.fleet).live,
            1,
            "the second, refused spawn must leave no child behind"
        );
    });
}

/// The in-process `exarch-agents` builtin checks a name, but a wire peer need not have come
/// through one — so the spawn spine checks it too, before a log is forked
/// or a listener dialled, rather than leaving it all to the enrolment.
#[test]
fn agent_start_refuses_a_malformed_name_before_child_construction() {
    with_spawnable_enquiries(3, |enquiries, _fleet, _agent| {
        let err = with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "help/er"))
        });
        let err = err.expect_err("a malformed name must be refused");
        assert!(
            err.describe().contains("ASCII letters"),
            "the refusal must carry the name rule; got: {}",
            err.describe()
        );
        assert_eq!(
            summary(enquiries.address, enquiries.fleet).live,
            0,
            "a refused spawn leaves no child behind"
        );
    });
}

/// Siblings in one turn all succeed off the same captured fuel, since the
/// parent's own is never debited.
#[test]
fn fuel_bounds_depth_not_fanout() {
    with_spawnable_enquiries(1, |enquiries, _fleet, agent| {
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "r1",
                    "exarch-agents `reply 'a'",
                )]))
                .then(Reply::tool_calls(vec![ral_call(
                    "r2",
                    "exarch-agents `reply 'b'",
                )]))
                .then(Reply::tool_calls(vec![ral_call(
                    "r3",
                    "exarch-agents `reply 'c'",
                )])),
        ));
        set_enquiries_provider(enquiries, provider);

        for i in 0..3 {
            let answer = with_parent(enquiries, move |enquiries, parent| {
                enquiries.ask(start_req(parent, "go", &format!("t{i}")))
            });
            assert!(
                answer.is_ok(),
                "sibling {i} must not be refused for lack of fuel: fuel \
             bounds depth, not fan-out"
            );
        }

        for _ in 0..3 {
            assert!(matches!(
                next_input(agent, enquiries.fleet),
                (
                    Post {
                        sender: Sender::Report { .. },
                        ..
                    },
                    Some(Extra::Ended {
                        outcome: Status::Replied(_),
                        ..
                    })
                )
            ));
        }
    });
}

/// The spawn site refuses a malformed grant before the host is asked.
#[test]
fn child_construction_refuses_a_malformed_grant() {
    with_spawnable_enquiries(3, |enquiries, _fleet, _agent| {
        let (enquired, report) = run_start(
            enquiries,
            r"exarch-agents `start [prompt: #'go'#, name: 'helper', type: `amnemon, grant: `restrict [net: 'yes'], model: `inherit]",
            |_, _| (),
        );
        assert!(enquired.is_none(), "the host must not be asked");
        let ral_core::protocol::Report::Ran(ran) = report else {
            panic!("a refused request still runs to an ending: {report:?}")
        };
        for expected in ["field \"net\"", "\"offline\""] {
            assert!(
                ran.rendered.contains(expected),
                "must name the axis and the valid tags, got: {}",
                ran.rendered
            );
        }
        assert_eq!(summary(enquiries.address, enquiries.fleet).live, 0);
    });
}

#[test]
fn stop_scopes_to_descendants_without_ending_their_lives_or_helpers() {
    with_fleet_enquiries(
        3,
        |_| {},
        |_, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", root.address(), root.home().child()),
            )
            .unwrap();
            let mut grandchild = test_agent(
                &fleet,
                TestAgentSpec::child("grandchild", &mid, mid.mailbox.home().child()),
            )
            .unwrap();
            let sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", root.address(), root.home().child()),
            )
            .unwrap();
            let great_grandchild = test_agent(
                &fleet,
                TestAgentSpec::child(
                    "great-grandchild",
                    &grandchild,
                    grandchild.mailbox.home().child(),
                ),
            )
            .unwrap();
            let mut body = actor_body(&fleet, &mid);
            let mut enquiries = Dispatch::new(&mut body, &mid, &fleet);
            let assert_stop_row = |enquiries: &mut Dispatch<'_>, refused| {
                let recorder = enquiries.body.log.seam();
                let before = commits(recorder).len();
                let syncs = recorder.sync_count();
                enquiries.agent_stop("grandchild").unwrap();
                let recorder = enquiries.body.log.seam();
                assert_eq!(recorder.sync_count(), syncs);
                let lines = commits(recorder);
                let [row] = &lines[before..] else {
                    panic!("Stop must write just its row");
                };
                assert!(matches!(row.values().as_slice(), [
                    Record::Display(Display::HarnessCall { verb, failed, .. }),
                    Record::Forensic(crate::record::Forensic::HarnessResult { .. }),
                ] if *verb == EnquiryAction::Stop && *failed == refused));
            };
            assert_stop_row(&mut enquiries, true);
            assert!(enquiries.audit().is_none());
            assert!(
                enquiries
                    .agent_stop("main")
                    .unwrap_err()
                    .describe()
                    .contains("not a descendant of yours")
            );
            assert!(enquiries.agent_stop("sibling").is_err());
            assert!(enquiries.agent_stop("mid").is_err());
            let (input, exchange) = take_job(&mut grandchild.mailbox, false)
                .expect("the parent task starts the descendant's job");
            assert!(matches!(
                input,
                (
                    Post {
                        sender: Sender::Agent { .. },
                        ..
                    },
                    _
                )
            ));
            grandchild.steer("human follow-up".into(), None).unwrap();
            assert_stop_row(&mut enquiries, false);
            assert!(
                enquiries
                    .audit()
                    .unwrap()
                    .contains("requested a stop for agent 'grandchild'")
            );
            assert!(exchange.is_cancelled());
            assert_eq!(grandchild.queued(), ["human follow-up"]);
            for helper in [
                root.address(),
                &mid,
                &sibling,
                &grandchild,
                &great_grandchild,
            ] {
                assert!(helper.is_live());
            }
        },
    );
}

#[test]
fn a_stop_that_cannot_append_its_row_cuts_the_run_without_an_act() {
    with_enquiries(|enquiries, root| {
        let mut child = test_agent(
            enquiries.fleet,
            TestAgentSpec::child("helper", root.address(), root.home().child()),
        )
        .unwrap();
        child.steer("go".into(), None).unwrap();
        let (_, exchange) = take_job(&mut child.mailbox, false).unwrap();
        let recorder = enquiries.body.log.seam();
        let dir = enquiries.fleet.launch.run_dir().clone();
        let before = dir.read(crate::record::RECORD).unwrap();
        let syncs = recorder.sync_count();
        recorder.fail_after(0);

        let error = enquiries
            .ask(Request::Agents(Agents::Stop("helper".into())))
            .unwrap_err();
        let recorder = enquiries.body.log.seam();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(
                recorder.check_available().unwrap_err().failure(),
            ))
        );
        assert!(exchange.is_cancelled(), "writer failure cuts the run");
        assert!(enquiries.audit().is_none());
        assert_eq!(recorder.sync_count(), syncs);
        assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
    });
}

/// The texts the enquiries's acts committed to the parent's record, in order.
fn harness_results(enquiries: &Dispatch<'_>) -> Vec<String> {
    agent_records(enquiries.body.log.seam())
        .into_iter()
        .filter_map(|record| match record {
            Record::Forensic(crate::record::Forensic::HarnessResult { text }) => Some(text),
            _ => None,
        })
        .collect()
}

/// A synthetic helper adopted into `enquiries`'s nursery, whose thread returns
/// `failures` once its life ends.
fn adopt_failing(
    enquiries: &mut Dispatch<'_>,
    helper: TestAgent,
    failures: Vec<String>,
) -> crate::bus::AgentAddress {
    let handle = (*helper).clone();
    enquiries.body.nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while helper.is_live() {
                assert!(Instant::now() < deadline, "the helper was never ended");
                std::thread::sleep(Duration::from_millis(2));
            }
            drop(helper);
            Teardown { failures }
        })),
    );
    handle
}

#[test]
fn stop_answers_say_what_they_did_or_why_they_refused() {
    with_fleet_enquiries(
        3,
        |_| {},
        |_, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", root.address(), root.home().child()),
            )
            .unwrap();
            let mut grandchild = test_agent(
                &fleet,
                TestAgentSpec::child("grandchild", &mid, mid.mailbox.home().child()),
            )
            .unwrap();
            let sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", root.address(), root.home().child()),
            )
            .unwrap();
            let mut body = actor_body(&fleet, &mid);
            let mut enquiries = Dispatch::new(&mut body, &mid, &fleet);
            for refused in ["sibling", "mid"] {
                let message = enquiries
                    .agent_stop(refused)
                    .unwrap_err()
                    .describe()
                    .into_owned();
                assert!(
                    message.contains(&format!("agent '{refused}' is not a descendant of yours"))
                        && message.contains("may only reach a descendant of yours"),
                    "{message}"
                );
            }
            enquiries.agent_stop("grandchild").unwrap();
            grandchild.steer("go".into(), None).unwrap();
            let (_, _exchange) = take_job(&mut grandchild.mailbox, false)
                .expect("the human prompt starts the descendant's job");
            enquiries.agent_stop("grandchild").unwrap();
            assert_eq!(
                harness_results(&enquiries)[2..],
                [
                    "agent 'grandchild' is at rest",
                    "stopped agent 'grandchild': its current exchange is cancelled; its own helpers work on",
                ]
            );
            assert!(sibling.is_live());
        },
    );
}

#[test]
fn dismiss_propagates_the_helpers_teardown_failures_to_its_parent() {
    with_spawnable_enquiries(3, |enquiries, fleet, root| {
        let helper = test_agent(
            &fleet,
            TestAgentSpec::child("helper", root.address(), root.home().child()),
        )
        .unwrap();
        let helper = adopt_failing(enquiries, helper, vec!["helper's teardown failure".into()]);
        let syncs = enquiries.body.log.seam().sync_count();
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs + 1);
        assert_eq!(harness_results(enquiries), ["dismissed agent 'helper'"]);
        assert_eq!(enquiries.body.failures, ["helper's teardown failure"]);
        assert!(!helper.is_live());
        assert!(fleet.registry.resolve("helper").is_none());
    });
}

#[test]
fn dismissing_an_already_joined_helper_does_not_claim_an_act() {
    with_enquiries(|enquiries, root| {
        let helper = test_agent(
            enquiries.fleet,
            TestAgentSpec::child("helper", root.address(), root.home().child()),
        )
        .unwrap();
        let helper = adopt_failing(enquiries, helper, vec![]);
        helper.close(Cause::Ended, None).unwrap();
        assert_eq!(enquiries.body.nursery.join(helper.id()), [] as [String; 0]);
        let syncs = enquiries.body.log.seam().sync_count();
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        let recorder = enquiries.body.log.seam();
        assert_eq!(recorder.sync_count(), syncs);
        assert!(enquiries.audit().is_none());
        let lines = commits(recorder);
        assert!(matches!(lines.last().unwrap().values().as_slice(), [
            Record::Display(Display::HarnessCall { verb, failed: true, .. }),
            Record::Forensic(crate::record::Forensic::HarnessResult { text }),
        ] if *verb == EnquiryAction::Dismiss && text == "agent 'helper' had already ended"));
    });
}

#[test]
fn message_reaches_a_working_peer_but_a_resting_helper_admits_only_its_parent() {
    with_fleet_enquiries(
        3,
        |_| {},
        |_, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", root.address(), root.home().child()),
            )
            .unwrap();
            let mut sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", root.address(), root.home().child()),
            )
            .unwrap();
            let mut body = actor_body(&fleet, &mid);
            let mut enquiries = Dispatch::new(&mut body, &mid, &fleet);
            let syncs = enquiries.body.log.seam().sync_count();
            enquiries.ask(message_req("main", "hi")).unwrap();
            assert_eq!(enquiries.body.log.seam().sync_count(), syncs + 1);
            assert!(
                enquiries
                    .ask(message_req("mid", "hi"))
                    .unwrap_err()
                    .describe()
                    .contains("is you")
            );
            let error = enquiries.ask(message_req("sibling", "hi")).unwrap_err();
            assert!(
                error
                    .describe()
                    .contains("rests; only 'main' can message it now")
            );
            let (input, _exchange) = take_job(&mut sibling.mailbox, false)
                .expect("the parent task starts the sibling's job");
            assert!(matches!(
                input,
                (
                    Post {
                        sender: Sender::Agent { .. },
                        ..
                    },
                    _
                )
            ));
            assert!(enquiries.ask(message_req("sibling", "hi")).is_ok());
            assert!(
                matches!(next_input(&mut sibling.mailbox, &fleet), (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\nhi\n[/EXARCH]"))
            );
        },
    );
}

#[test]
fn dismiss_joins_a_resting_helper_and_reuses_its_name() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        set_enquiries_provider(
            enquiries,
            Arc::new(Provider::scripted(
                "test-model",
                Script::new()
                    .then(Reply::tool_calls(vec![ral_call(
                        "first",
                        "exarch-agents `reply 'one'",
                    )]))
                    .then(Reply::tool_calls(vec![ral_call(
                        "second",
                        "exarch-agents `reply 'two'",
                    )])),
            )),
        );
        with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "helper"))
        })
        .unwrap();
        assert!(matches!(
            next_input(agent, &fleet),
            (
                Post {
                    sender: Sender::Report { .. },
                    ..
                },
                Some(Extra::Ended {
                    outcome: Status::Replied(_),
                    ..
                })
            )
        ));
        let old = fleet.registry.resolve("helper").unwrap();
        wait_at_rest(&old);
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        assert!(!old.is_live());
        assert!(!enquiries.body.nursery.holds(old.id()));
        assert!(
            fleet.registry.resolve("helper").is_none(),
            "dismiss returns only after the name is released"
        );
        with_parent(enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "again", "helper"))
        })
        .unwrap();
        let newest = fleet.registry.resolve("helper").unwrap();
        assert_ne!(old.id(), newest.id());
        let Next::Hand(mut hand) = agent.next(true) else {
            panic!("the dismissed helper's join precedes the new helper's report");
        };
        assert_eq!(hand.join().unwrap(), Some(old.id()));
        drop(hand);
        assert!(matches!(
            next_input(agent, &fleet),
            (
                Post {
                    sender: Sender::Report { .. },
                    ..
                },
                Some(Extra::Ended {
                    outcome: Status::Replied(_),
                    ..
                })
            )
        ));
        wait_at_rest(&newest);
        assert_eq!(
            str_field(&enquiries.agent_read("helper".into()).unwrap(), "reply"),
            Some("two")
        );
    });
}

#[test]
fn dismiss_refuses_a_grandchild_and_leaves_both_lives_untouched() {
    with_spawnable_enquiries(3, |enquiries, fleet, root| {
        let child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", root.address(), root.home().child()),
        )
        .unwrap();
        adopt_synthetic(enquiries, &child);
        let grandchild = test_agent(
            &fleet,
            TestAgentSpec::child("grandchild", &child, child.mailbox.home().child()),
        )
        .unwrap();
        let error = enquiries
            .ask(Request::Agents(Agents::Dismiss("grandchild".into())))
            .unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Agent(
                crate::failure::AgentFailure::NotOwned("grandchild".into())
            ))
        );
        assert!(
            error
                .plain()
                .contains("dismiss only an agent you started; its parent may dismiss it")
        );
        assert!(child.is_live());
        assert!(grandchild.is_live());
        assert!(enquiries.body.nursery.holds(child.id()));
    });
}

#[test]
fn clearing_a_pin_emits_unpin_before_the_spawn_record() {
    let mut session = crate::agent::Agent::for_test("system").unwrap();
    let feed = crate::agent::testkit::observe(&session);
    let rx = feed.rx();
    let _ = session.ral(
        &ral_core::process::SessionScope::default().child(),
        r#"exarch-pins `clear "test-marker"; exarch-agents `start [prompt: #'go'#, name: 't', type: `amnemon, grant: `confined, model: `inherit]"#,
        5,
    );

    let mut saw_unpin = false;
    let mut saw_spawn = false;
    for signal in rx.drain_pending() {
        match signal {
            Signal::Transient(id, Transient::Unpin { .. }) if id == session.id() => {
                saw_unpin = true;
            }
            Signal::Commit(commits) => {
                for fact in commits
                    .iter()
                    .filter(|commit| commit.agent() == session.id())
                    .flat_map(Commit::records)
                {
                    if let Record::Display(Display::HarnessCall { verb, .. }) = fact.value()
                        && *verb == EnquiryAction::Spawn
                    {
                        assert!(
                            saw_unpin,
                            "pin clear must emit Unpin before the spawn's HarnessCall"
                        );
                        saw_spawn = true;
                    }
                }
            }
            _ => {}
        }
    }
    assert!(
        saw_spawn,
        "the agent spawn's HarnessCall chrome must have been emitted"
    );
}

/// Each call also puts a subject-less act on the rail, carrying its value.
#[test]
fn reply_stages_the_payload_last_write_wins() {
    with_enquiries(|enquiries, agent| {
        take_seed(agent, enquiries.fleet);
        let recorder = enquiries.body.log.seam();
        let start = commits(recorder).len();
        let syncs = recorder.sync_count();
        for payload in ["first", "second"] {
            enquiries
                .ask(reply_req(text(payload)))
                .expect("a returning agent's reply must succeed");
        }
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs);

        assert_eq!(
            enquiries.body.reply.take(),
            Some(FOValue::String {
                value: "second".into()
            }),
            "the last staged reply wins"
        );

        let lines = commits(enquiries.body.log.seam());
        assert_eq!(lines.len() - start, 2);
        for (line, expected) in lines[start..].iter().zip(["first", "second"]) {
            assert!(matches!(line.values().as_slice(), [
                Record::Display(Display::HarnessCall { verb, subject: None, payload, failed: false }),
                Record::Forensic(crate::record::Forensic::HarnessResult { .. }),
            ] if *verb == EnquiryAction::Reply && payload == expected));
        }
    });
}

#[test]
fn reply_refuses_a_poisoned_mail_cell_without_staging_a_value() {
    with_enquiries(|enquiries, agent| {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _result = agent
                    .address()
                    .inspect(|_| panic!("panic under the run lock"));
            }))
            .is_err()
        );
        let error = enquiries.agent_reply(text("not staged")).unwrap_err();
        let failure = agent.address().inspect(|_| ()).unwrap_err().failure();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(failure))
        );
        assert!(!agent.address().is_live());
        assert!(enquiries.fleet.log.check_available().is_err());
        assert!(enquiries.body.reply.is_none());
    });
}

#[test]
fn a_helper_started_with_inherit_after_a_model_switch_runs_on_the_switched_provider() {
    use crate::agent::Agent;
    use crate::provider::{Account, Bureau, Choice, Pick, Tuning, Via};
    use crate::record::Forensic;

    let mut parent = Agent::for_test("system").unwrap();
    let pick = Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "inherited-switch".into(),
            via: Some(Via::parse("deepinfra").unwrap()),
        },
        tuning: Tuning {
            temperature: Some(0.6),
            ..Tuning::default()
        },
    };
    // Only model inheritance is under test; loading a host-dependent base is not.
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("spawn-and-reply", "exarch-agents `start [prompt: #'say hi'#, name: 'switched-helper', type: `amnemon, grant: `inherit, model: `inherit]; exarch-agents `reply 'parent done'")]))
        .then(Reply::tool_calls(vec![ral_call("child-reply", "exarch-agents `reply 'switched child'")]))
        .then(Reply::text("helper acknowledged"));
    Arc::get_mut(&mut parent.fleet)
        .expect("the unlaunched parent alone owns its fleet")
        .launch
        .policy
        .bureau = Arc::new(Bureau::scripted([script]));
    let address = parent.address().clone();
    let host = crate::agent::testkit::host(parent);
    let root = host.children()[0];
    let port = host.port();
    port.command(root, crate::bus::Command::Model(pick.clone()))
        .unwrap();
    // FIFO puts the switch before the prompt, without polling the shared state.
    address
        .stage_for_test(SeedKind::Prompt, "start an inheriting helper".into())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut helper = None;
    let mut child_replied = false;
    let mut child_requested = false;
    while !child_replied || !child_requested {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the inheriting helper requests and replies");
        match signal {
            Signal::Born(id, born) if born.name == "switched-helper" => {
                assert_eq!(born.parent, Some(root));
                let selected = port.row(id).unwrap().selected;
                assert_eq!(selected.model, pick.choice.model);
                assert_eq!(selected.account, pick.choice.account.id.as_str());
                assert_eq!(selected.tuning, pick.tuning);
                assert_eq!(selected.via, pick.choice.via);
                helper = Some(id);
            }
            Signal::Commit(commits) => {
                for record in commits
                    .iter()
                    .filter(|commit| Some(commit.agent()) == helper)
                    .flat_map(Commit::records)
                {
                    match record.value() {
                        Record::Forensic(Forensic::TurnStarted { tuning, via, .. }) => {
                            assert_eq!(tuning, &pick.tuning);
                            assert_eq!(via, &pick.choice.via);
                            child_requested = true;
                        }
                        Record::Control(crate::record::Control::Status {
                            status: Status::Replied(value),
                        }) => {
                            assert_eq!(value, &text("switched child"));
                            child_replied = true;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn agent_read_preserves_causes_refusal_envelopes_and_portable_panic() {
    use crate::failure::{AgentFailure, ExarchFailure};
    use ral_core::fact::{ProtocolFailure, Reason};
    use ral_core::protocol::WireError;

    let original = Error::new(Reason::Protocol(Box::new(
        ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_context("original host context")
    .with_hint("first")
    .with_hint("second");
    for failure in [
        Cause::NoReply,
        Cause::Provider(
            crate::provider::ProviderError::stream_ended_without_end("test-service", "test-model")
                .failure(),
        ),
        Cause::Panicked("private lifecycle panic evidence".into()),
        Cause::Refused(WireError::from(original.clone())),
    ] {
        with_spawnable_enquiries(3, |enquiries, fleet, agent| {
            let mut child = test_agent(
                &fleet,
                TestAgentSpec::child("helper", agent.address(), agent.home().child()),
            )
            .unwrap();
            crate::agent::testkit::take_task(&mut child.mailbox);
            adopt_synthetic(enquiries, &child);
            child
                .deliver_report(Status::Failed(failure.clone()))
                .unwrap();
            let error = enquiries.agent_read("helper".into()).unwrap_err();
            match failure {
                Cause::Refused(_) => {
                    assert_eq!(error.reason, original.reason);
                    assert_eq!(error.context(), original.context());
                    assert_eq!(error.hints(), original.hints());
                }
                cause => {
                    assert_eq!(
                        error.reason,
                        Reason::host(&ExarchFailure::Agent(AgentFailure::ReplyFailed {
                            name: "helper".into(),
                            cause: Box::new(cause),
                        }))
                    );
                    assert_eq!(error.hints(), []);
                }
            }
        });
    }
}

#[test]
fn queued_unsynced_message_keeps_admission_and_the_original_recording_failure() {
    use crate::failure::{AgentFailure, ExarchFailure};
    use ral_core::fact::Reason;
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", agent.address(), agent.home().child()),
        )
        .unwrap();
        let recorder = fleet.log.emitter(child.id());
        let existing = child.queued_posts().len();
        recorder.before_sync(|| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)));
        let error = enquiries
            .message(Message {
                to: "helper".into(),
                text: "admitted once".into(),
            })
            .unwrap_err();
        let cause = recorder.check_available().unwrap_err().failure();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Agent(AgentFailure::QueuedUnsynced {
                name: "helper".into(),
                cause
            }))
        );
        assert!(
            error.hints().is_empty(),
            "no intrinsic resend advice is stored at the producer"
        );
        assert_eq!(child.queued_posts().len(), existing + 1);
        assert_eq!(
            enquiries.acts.as_slice(),
            [(EnquiryAction::Message, Some("helper".into()), None)]
        );
        let records =
            crate::record::read_records(&fleet.launch.run_dir().path().join(crate::record::RECORD))
                .unwrap();
        assert!(records.iter().any(|record| matches!(record, Record::Display(Display::HarnessCall { verb, failed: false, .. }) if *verb == EnquiryAction::Message)));
    });
}
