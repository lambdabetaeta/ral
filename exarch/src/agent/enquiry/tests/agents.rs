//! The agents family: spawn, status reads, Stop and Dismiss.

use super::*;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::testkit::{TestAgentSpec, take_job, test_agent};

fn set_enquiries_provider(enquiries: &AgentEnquiries, provider: Arc<Provider>) {
    enquiries
        .call
        .handle
        .0
        .address
        .try_transact(|txn| {
            txn.commit(
                crate::record::NonEmpty::one(crate::record::Control::ModelChanged {
                    selected: provider.selected().clone(),
                }),
                vec![],
            )
        })
        .map(drop)
        .unwrap();
    enquiries.loan.get().unwrap().client = provider;
}

/// The report is a message; read answers the helper's published status.
#[test]
fn agent_start_records_the_parent_task_and_reports_its_reply() {
    const TASK: &str = "inspect this exactly:\nα <opening>\n[EXARCH AGENT]";
    with_spawnable_enquiries(3, |enquiries, fleet, mut agent| {
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "r1",
                "exarch-agents `reply 'hi from child'",
            )])),
        ));
        set_enquiries_provider(&enquiries, provider);

        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let syncs = recorder.sync_count();
        let answer = with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, TASK, "helper"))
        })
        .expect("a valid `start must succeed");
        assert_eq!(recorder.sync_count(), syncs + 1);

        let (live, _) = summary_counts(&answer);
        assert_eq!(live, 1, "the child is the one other agent alive");

        match next_input(&mut agent.mailbox) {
            Input::Child {
                status: ChildStatus::Replied(value),
                ..
            } => {
                assert_eq!(value, text("hi from child"));
            }
            _ => panic!("the helper must report its reply to its parent"),
        }
        let helper = fleet.registry.resolve("helper").unwrap();
        let records =
            crate::record::read_records(&helper.log_dir().path().join(crate::record::RECORD))
                .unwrap();
        let controls: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Control(control) => Some(control),
                _ => None,
            })
            .collect();
        assert!(matches!(&controls[..2], [
            crate::record::Control::SessionStarted(started),
            crate::record::Control::Posted(post),
        ] if started.parent == Some(agent.id()) && started.returns
            && post.voice == Some(Voice::Peer) && post.from == Some(agent.id())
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

fn adopt_synthetic(enquiries: &AgentEnquiries, helper: &TestAgent) {
    let thread = Joined::new(std::thread::spawn(|| Teardown {
        failures: Vec::new(),
    }));
    enquiries
        .loan
        .get()
        .unwrap()
        .nursery
        .adopt((**helper).clone(), thread);
}

#[test]
fn read_answers_the_published_reply_even_after_the_helper_ends() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", &agent, agent.mailbox.home().child()),
        )
        .unwrap();
        adopt_synthetic(&enquiries, &child);
        child
            .report(ChildStatus::Replied(text("hi from child")))
            .unwrap();
        for ended in [false, true] {
            if ended {
                child.end();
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
            TestAgentSpec::child("helper", &agent, agent.mailbox.home().child()),
        )
        .unwrap();
        let handle = crate::agent::AgentHandle::clone(&child);
        crate::agent::testkit::take_task(&handle, &mut child.mailbox);
        adopt_synthetic(&enquiries, &child);
        let grandchild = test_agent(
            &fleet,
            TestAgentSpec::child("grandchild", &child, child.mailbox.home().child()),
        )
        .unwrap();
        grandchild
            .report(ChildStatus::Replied(text("not yours")))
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
            .report(ChildStatus::Failed(crate::record::ChildFailure::Cause(
                crate::failure::HelperFailure::Connection(
                    ral_core::fact::ConnectionFailure::Closed(
                        ral_core::fact::ConnectionClosed::TransportDropped,
                    ),
                ),
            )))
            .unwrap();
        assert_eq!(
            enquiries.agent_read("helper".into()).unwrap_err().reason,
            Reason::host(&ExarchFailure::Agent(
                crate::failure::AgentFailure::ReplyFailed {
                    name: "helper".into(),
                    cause: Box::new(crate::failure::HelperFailure::Connection(
                        ral_core::fact::ConnectionFailure::Closed(
                            ral_core::fact::ConnectionClosed::TransportDropped,
                        ),
                    )),
                },
            ))
        );
        let silent = test_agent(
            &fleet,
            TestAgentSpec::child("silent", &agent, agent.mailbox.home().child()),
        )
        .unwrap();
        adopt_synthetic(&enquiries, &silent);
        silent.end();
        assert!(
            enquiries
                .agent_read("silent".into())
                .unwrap_err()
                .describe()
                .contains("has no reply to read")
        );
        child.report(ChildStatus::Stopped).unwrap();
        let error = enquiries.agent_read("helper".into()).unwrap_err();
        assert!(error.describe().contains("stopped without a reply to read"));
        assert!(!error.describe().contains("message it to continue"));
        assert!(error.plain().contains("hint: message it to continue"));
    });
}

#[test]
fn read_refuses_an_old_reply_while_a_follow_up_is_working() {
    with_spawnable_enquiries(3, |enquiries, fleet, agent| {
        let child = test_agent(
            &fleet,
            TestAgentSpec::child("helper", &agent, agent.mailbox.home().child()),
        )
        .unwrap();
        adopt_synthetic(&enquiries, &child);
        child
            .report(ChildStatus::Replied(text("old answer")))
            .unwrap();
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let before = (recorded_lines(&recorder).len(), recorder.sync_count());
        let answer = enquiries
            .ask(Request::Agents(Agents::Read("helper".into())))
            .unwrap();
        assert_eq!(str_field(&answer, "reply"), Some("old answer"));
        assert_eq!(
            (recorded_lines(&recorder).len(), recorder.sync_count()),
            before
        );
        child.message(&agent, "follow up".into()).unwrap();
        assert!(
            enquiries
                .agent_read("helper".into())
                .unwrap_err()
                .describe()
                .contains("still working")
        );
        assert_eq!(
            (recorded_lines(&recorder).len(), recorder.sync_count()),
            before
        );
    });
}

/// The state *is* the answer, not a receipt about the child just started:
/// the roster a spawn answers with carries a sibling that spawn never
/// touched, so nothing has to ask again to see what the fleet now is.
#[test]
fn start_answers_the_fleets_state_not_a_receipt() {
    with_spawnable_enquiries(3, |enquiries, fleet, mut agent| {
        set_enquiries_provider(
            &enquiries,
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
            &enquiries.call.handle,
            agent.mailbox.home().child(),
        );
        let _already_there = crate::agent::testkit::test_agent(&fleet, sibling)
            .expect("a fresh child of a live parent");

        let (live, _) = summary_counts(
            &with_parent(&enquiries, |enquiries, parent| {
                enquiries.ask(start_req(parent, "go", "helper"))
            })
            .expect("the spawn must succeed"),
        );
        assert_eq!(
            live, 2,
            "the spawn counts the fleet's state, the sibling it did not start included"
        );
        let rows = listed(&enquiries);
        let mut names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            vec!["already-there", "helper", "parent"],
            "and `list names them, the reader among them"
        );

        assert!(matches!(
            next_input(&mut agent.mailbox),
            Input::Child {
                status: ChildStatus::Replied(_),
                ..
            }
        ));
    });
}

/// `Inherit` is the parent's own `Arc<Provider>`, and a configured role the
/// very `Arc` the human bound.
#[test]
fn inherit_is_the_parents_provider_and_a_role_the_bound_one() {
    let bound = Arc::new(Provider::scripted("role-model", Script::new()));
    let roles = crate::provider::roles::Roles(std::collections::BTreeMap::from([(
        "cheap".to_string(),
        Arc::clone(&bound),
    )]));
    let launch = crate::agent::fleet::Launch {
        roles,
        ..crate::agent::fleet::Launch::for_test()
    };
    with_fleet_enquiries(3, launch, |enquiries, _, _agent| {
        let body = enquiries.loan.get().unwrap();
        let parent = body.client.clone();
        let inherited = enquiries
            .child_provider(&body, &Selection::Inherit)
            .unwrap();
        assert!(Arc::ptr_eq(&parent, &inherited));
        let child = enquiries
            .child_provider(&body, &Selection::Role("cheap".into()))
            .unwrap();
        assert!(Arc::ptr_eq(&bound, &child));
    });
}

/// An unbound role is refused before child construction.
#[test]
fn a_refused_role_never_registers_a_child() {
    let bound = Arc::new(Provider::scripted("role-model", Script::new()));
    let configured = crate::agent::fleet::Launch {
        roles: crate::provider::roles::Roles(std::collections::BTreeMap::from([(
            "cheap".to_string(),
            bound,
        )])),
        ..crate::agent::fleet::Launch::for_test()
    };
    for (launch, offered) in [
        (crate::agent::fleet::Launch::for_test(), vec![]),
        (configured, vec!["cheap".into()]),
    ] {
        with_fleet_enquiries(3, launch, |enquiries, _, _agent| {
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
                summary(&enquiries.call.handle, &enquiries.call.fleet).live,
                0,
                "a refused role must never register a child"
            );
        });
    }
}

#[test]
fn agent_start_refuses_at_zero_fuel_with_the_exhaustion_text() {
    with_spawnable_enquiries(0, |enquiries, _fleet, _agent| {
        let err = with_parent(&enquiries, |enquiries, parent| {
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
        set_enquiries_provider(&enquiries, provider);

        let answer = with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "helper"))
        });
        assert!(answer.is_ok(), "the first spawn must succeed");

        let err = with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go again", "helper"))
        });
        let err = err.expect_err("a second spawn naming a live agent must be refused");
        assert!(
            err.describe().contains("already bears the name 'helper'"),
            "got: {}",
            err.describe()
        );
        assert_eq!(
            summary(&enquiries.call.handle, &enquiries.call.fleet).live,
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
        let err = with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "help/er"))
        });
        let err = err.expect_err("a malformed name must be refused");
        assert!(
            err.describe().contains("ASCII letters"),
            "the refusal must carry the name rule; got: {}",
            err.describe()
        );
        assert_eq!(
            summary(&enquiries.call.handle, &enquiries.call.fleet).live,
            0,
            "a refused spawn leaves no child behind"
        );
    });
}

/// Siblings in one turn all succeed off the same captured fuel, since the
/// parent's own is never debited.
#[test]
fn fuel_bounds_depth_not_fanout() {
    with_spawnable_enquiries(1, |enquiries, _fleet, mut agent| {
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
        set_enquiries_provider(&enquiries, provider);

        for i in 0..3 {
            let answer = with_parent(&enquiries, move |enquiries, parent| {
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
                next_input(&mut agent.mailbox),
                Input::Child {
                    status: ChildStatus::Replied(_),
                    ..
                }
            ));
        }
    });
}

/// The spawn site refuses a malformed grant before the host is asked.
#[test]
fn child_construction_refuses_a_malformed_grant() {
    with_spawnable_enquiries(3, |enquiries, _fleet, _agent| {
        let (enquired, report) = run_start(
            &enquiries,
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
        assert_eq!(
            summary(&enquiries.call.handle, &enquiries.call.fleet).live,
            0
        );
    });
}

#[test]
fn stop_scopes_to_descendants_without_ending_their_lives_or_helpers() {
    with_fleet_enquiries(
        3,
        crate::agent::fleet::Launch::for_test(),
        |mut enquiries, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", &root, root.mailbox.home().child()),
            )
            .unwrap();
            let mut grandchild = test_agent(
                &fleet,
                TestAgentSpec::child("grandchild", &mid, mid.mailbox.home().child()),
            )
            .unwrap();
            let sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", &root, root.mailbox.home().child()),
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
            enquiries.call.handle = (*mid).clone();
            enquiries.call.home = mid.mailbox.home();
            let recorder = enquiries.loan.get().unwrap().log.record_emitter();
            let assert_stop_row = |refused| {
                let before = recorded_lines(&recorder).len();
                let syncs = recorder.sync_count();
                enquiries.agent_stop("grandchild").unwrap();
                assert_eq!(recorder.sync_count(), syncs);
                let lines = recorded_lines(&recorder);
                let [row] = &lines[before..] else {
                    panic!("Stop must write just its row");
                };
                assert!(matches!(line_values(row).as_slice(), [
                    Record::Display(Display::HarnessCall { verb, failed, .. }),
                    Record::Forensic(crate::record::Forensic::HarnessResult { .. }),
                ] if verb == "stop" && *failed == refused));
            };
            assert_stop_row(true);
            assert!(enquiries.call.audit().is_none());
            assert!(
                enquiries
                    .agent_stop("parent")
                    .unwrap_err()
                    .describe()
                    .contains("not a descendant of yours")
            );
            assert!(enquiries.agent_stop("sibling").is_err());
            assert!(enquiries.agent_stop("mid").is_err());
            grandchild.steer("go".into(), None).unwrap();
            let (_, exchange) = take_job(&mut grandchild.mailbox, Rest { pending: false })
                .expect("a human message resumes the descendant");
            grandchild.steer("human follow-up".into(), None).unwrap();
            assert_stop_row(false);
            assert!(
                enquiries
                    .call
                    .audit()
                    .unwrap()
                    .contains("stopped agent 'grandchild'")
            );
            assert!(exchange.is_cancelled());
            assert_eq!(grandchild.queued(), ["human follow-up"]);
            for helper in [&root, &mid, &sibling, &grandchild, &great_grandchild] {
                assert!(helper.is_live());
            }
        },
    );
}

#[test]
fn a_stop_that_cannot_append_its_row_does_not_interrupt() {
    for bound in [false, true] {
        with_enquiries(|enquiries, root| {
            let life = root.mailbox.home().child();
            let mut child = test_agent(
                &enquiries.call.fleet,
                TestAgentSpec::child("helper", &root, life.child()),
            )
            .unwrap();
            child.steer("go".into(), None).unwrap();
            let (_, exchange) = take_job(&mut child.mailbox, Rest { pending: false }).unwrap();
            let recorder = enquiries.loan.get().unwrap().log.record_emitter();
            if bound {
                recorder.bind(life);
            }
            let before = (recorded_lines(&recorder).len(), recorder.sync_count());
            recorder.fail_after(0);

            let error = enquiries
                .ask(Request::Agents(Agents::Stop("helper".into())))
                .unwrap_err();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Recording(
                    recorder.check_available().unwrap_err().failure(),
                ))
            );
            assert_eq!(
                exchange.cause(),
                bound.then_some(ral_core::process::CancelCause::Cancelled),
                "only the bound recording fault may cancel the exchange"
            );
            assert!(child.status().unwrap().working());
            assert!(enquiries.call.audit().is_none());
            assert_eq!(
                (recorded_lines(&recorder).len(), recorder.sync_count()),
                before
            );
        });
    }
}

/// The texts the enquiries's acts committed to the parent's record, in order.
fn harness_results(enquiries: &AgentEnquiries) -> Vec<String> {
    let body = enquiries.loan.get().unwrap();
    crate::record::read_records(&body.log.dir().path().join(crate::record::RECORD))
        .unwrap()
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
    enquiries: &AgentEnquiries,
    helper: TestAgent,
    failures: Vec<String>,
) -> crate::agent::AgentHandle {
    let handle = (*helper).clone();
    enquiries.loan.get().unwrap().nursery.adopt(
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
        crate::agent::fleet::Launch::for_test(),
        |mut enquiries, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", &root, root.mailbox.home().child()),
            )
            .unwrap();
            let mut grandchild = test_agent(
                &fleet,
                TestAgentSpec::child("grandchild", &mid, mid.mailbox.home().child()),
            )
            .unwrap();
            let sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", &root, root.mailbox.home().child()),
            )
            .unwrap();
            enquiries.call.handle = (*mid).clone();
            enquiries.call.home = mid.mailbox.home();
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
            let (_, _exchange) = take_job(&mut grandchild.mailbox, Rest { pending: false })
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
            TestAgentSpec::child("helper", &root, root.mailbox.home().child()),
        )
        .unwrap();
        let helper = adopt_failing(&enquiries, helper, vec!["helper's teardown failure".into()]);
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let syncs = recorder.sync_count();
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        assert_eq!(recorder.sync_count(), syncs + 1);
        assert_eq!(harness_results(&enquiries), ["agent 'helper' dismissed"]);
        assert_eq!(
            enquiries.loan.get().unwrap().failures,
            ["helper's teardown failure"]
        );
        assert!(!helper.is_live());
        assert!(fleet.registry.resolve("helper").is_none());
    });
}

#[test]
fn dismissing_an_already_joined_helper_does_not_claim_an_act() {
    with_enquiries(|enquiries, root| {
        let helper = test_agent(
            &enquiries.call.fleet,
            TestAgentSpec::child("helper", &root, root.mailbox.home().child()),
        )
        .unwrap();
        let helper = adopt_failing(&enquiries, helper, vec![]);
        helper.end();
        assert_eq!(
            enquiries.loan.get().unwrap().nursery.join(helper.id()),
            [] as [String; 0]
        );
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let syncs = recorder.sync_count();
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        assert_eq!(recorder.sync_count(), syncs);
        assert!(enquiries.call.audit().is_none());
        let lines = recorded_lines(&recorder);
        assert!(matches!(line_values(lines.last().unwrap()).as_slice(), [
            Record::Display(Display::HarnessCall { verb, failed: true, .. }),
            Record::Forensic(crate::record::Forensic::HarnessResult { text }),
        ] if verb == "dismiss" && text == "agent 'helper' had already ended"));
    });
}

#[test]
fn message_reaches_a_working_peer_but_a_resting_helper_admits_only_its_parent() {
    with_fleet_enquiries(
        3,
        crate::agent::fleet::Launch::for_test(),
        |mut enquiries, fleet, root| {
            let mid = test_agent(
                &fleet,
                TestAgentSpec::child("mid", &root, root.mailbox.home().child()),
            )
            .unwrap();
            let mut sibling = test_agent(
                &fleet,
                TestAgentSpec::child("sibling", &root, root.mailbox.home().child()),
            )
            .unwrap();
            enquiries.call.handle = (*mid).clone();
            enquiries.call.home = mid.mailbox.home();
            let recorder = enquiries.loan.get().unwrap().log.record_emitter();
            let syncs = recorder.sync_count();
            enquiries.ask(message_req("parent", "hi")).unwrap();
            assert_eq!(recorder.sync_count(), syncs + 1);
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
                    .contains("rests; only 'parent' can message it now")
            );
            sibling.steer("go".into(), None).unwrap();
            let (_, _exchange) = take_job(&mut sibling.mailbox, Rest { pending: false })
                .expect("the human prompt starts the sibling's job");
            assert!(enquiries.ask(message_req("sibling", "hi")).is_ok());
            assert!(
                matches!(next_input(&mut sibling.mailbox), Input::Message(message) if message.text == "hi")
            );
        },
    );
}

#[test]
fn dismiss_joins_a_resting_helper_and_reuses_its_name() {
    with_spawnable_enquiries(3, |enquiries, fleet, mut agent| {
        set_enquiries_provider(
            &enquiries,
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
        with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "go", "helper"))
        })
        .unwrap();
        assert!(matches!(
            next_input(&mut agent.mailbox),
            Input::Child {
                status: ChildStatus::Replied(_),
                ..
            }
        ));
        let old = fleet.registry.resolve("helper").unwrap();
        wait_at_rest(&old);
        enquiries
            .ask(Request::Agents(Agents::Dismiss("helper".into())))
            .unwrap();
        assert!(!old.is_live());
        assert!(!enquiries.loan.get().unwrap().nursery.holds(old.id()));
        assert!(
            fleet.registry.resolve("helper").is_none(),
            "dismiss returns only after the name is released"
        );
        with_parent(&enquiries, |enquiries, parent| {
            enquiries.ask(start_req(parent, "again", "helper"))
        })
        .unwrap();
        let newest = fleet.registry.resolve("helper").unwrap();
        assert_ne!(old.id(), newest.id());
        let Next::Hand(mut hand) = agent.mailbox.next(Rest { pending: true }) else {
            panic!("the dismissed helper's join precedes the new helper's report");
        };
        assert_eq!(hand.join().unwrap(), Some(old.id()));
        drop(hand);
        assert!(matches!(
            next_input(&mut agent.mailbox),
            Input::Child {
                status: ChildStatus::Replied(_),
                ..
            }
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
            TestAgentSpec::child("helper", &root, root.mailbox.home().child()),
        )
        .unwrap();
        adopt_synthetic(&enquiries, &child);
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
        assert!(enquiries.loan.get().unwrap().nursery.holds(child.id()));
    });
}

/// The read-after-write law once more, through a real spawn: a surfaced
/// value must render before an enquiry raised after it in the same run.
#[test]
fn surface_then_spawn_observes_the_surface_first() {
    let mut session = crate::agent::Agent::for_test("system").unwrap();
    let (tx, rx) = channel();
    let emit = Emitter::new(tx, session.id());
    let _ = session.ral(
        &ral_core::process::SessionScope::default().child(),
        r#"exarch-pins `clear "test-marker"; exarch-agents `start [prompt: #'go'#, name: 't', type: `amnemon, grant: `confined, model: `inherit]"#,
        5,
        &emit,
    );
    drop(emit);

    let mut saw_unpin = false;
    let mut saw_spawn = false;
    while let Ok(sig) = rx.try_recv() {
        match sig {
            Signal::Transient(_, Transient::Unpin { .. }) => saw_unpin = true,
            Signal::Commit(_, commit) => {
                for fact in commit.records() {
                    if let Record::Display(Display::HarnessCall { verb, .. }) = fact.value()
                        && verb == "spawn"
                    {
                        assert!(
                            saw_unpin,
                            "the surfaced unpin must be observed before the spawn's HarnessCall line"
                        );
                        saw_spawn = true;
                    }
                }
            }
            Signal::Born(..) | Signal::Transient(..) | Signal::Synced { .. } => {}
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
    with_enquiries(|enquiries, _agent| {
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let start = recorded_lines(&recorder).len();
        let syncs = recorder.sync_count();
        for payload in ["first", "second"] {
            enquiries
                .ask(reply_req(text(payload)))
                .expect("a returning agent's reply must succeed");
        }
        assert_eq!(recorder.sync_count(), syncs);

        assert_eq!(
            enquiries.loan.get().unwrap().reply.take(),
            Some(FOValue::String {
                value: "second".into()
            }),
            "the last staged reply wins"
        );

        let lines = recorded_lines(&recorder);
        assert_eq!(lines.len() - start, 2);
        for (line, expected) in lines[start..].iter().zip(["first", "second"]) {
            assert!(matches!(line_values(line).as_slice(), [
                Record::Display(Display::HarnessCall { verb, subject: None, payload, failed: false }),
                Record::Forensic(crate::record::Forensic::HarnessResult { .. }),
            ] if verb == "reply" && payload == expected));
        }
    });
}

#[test]
fn a_failed_reply_append_does_not_stage_an_answer() {
    with_enquiries(|enquiries, _| {
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let before = (recorded_lines(&recorder).len(), recorder.sync_count());
        recorder.fail_after(0);
        let error = enquiries.ask(reply_req(text("not recorded"))).unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(
                recorder.check_available().unwrap_err().failure(),
            ))
        );
        assert!(enquiries.loan.get().unwrap().reply.is_none());
        assert!(enquiries.call.audit().is_none());
        assert_eq!(
            (recorded_lines(&recorder).len(), recorder.sync_count()),
            before
        );
    });
}

#[test]
fn reply_refuses_a_poisoned_mail_cell_without_staging_a_value() {
    with_enquiries(|enquiries, agent| {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _result = agent.0.address.transact(|_| panic!("poison the mail cell"));
            }))
            .is_err()
        );
        let error = enquiries.agent_reply(text("not staged")).unwrap_err();
        let failure = agent.status().err().unwrap().failure();
        assert_eq!(
            failure,
            crate::failure::RecordingFailure::CellPoisoned(agent.id().get().into())
        );
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(failure))
        );
        assert!(
            error
                .plain()
                .contains("resuming the run rebuilds its state from the log")
        );
        assert!(enquiries.loan.get().unwrap().reply.is_none());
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
        .bureau = Arc::new(Bureau::scripted([script]));
    let host = crate::agent::testkit::host(parent);
    let root = host.children()[0];
    let port = host.port();
    port.command(root, crate::bus::Command::Model(pick.clone()))
        .unwrap();
    // FIFO puts the switch before the prompt, without polling the shared state.
    port.submit(root, "start an inheriting helper".into(), None)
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
            Signal::Commit(id, commit) if Some(id) == helper => {
                for record in commit.records() {
                    match record.value() {
                        Record::Forensic(Forensic::TurnStarted { tuning, via, .. }) => {
                            assert_eq!(tuning, &pick.tuning);
                            assert_eq!(via, &pick.choice.via);
                            child_requested = true;
                        }
                        Record::Control(crate::record::Control::Status {
                            status: ChildStatus::Replied(value),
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
    use crate::failure::{AgentFailure, ExarchFailure, HelperFailure};
    use crate::record::ChildFailure;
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
        ChildFailure::Cause(HelperFailure::NoReply),
        ChildFailure::Cause(HelperFailure::Provider(
            crate::provider::ProviderError::stream_ended_without_end("test-service", "test-model")
                .failure(),
        )),
        ChildFailure::Panicked("private lifecycle panic evidence".into()),
        ChildFailure::Refused(WireError::of(&original)),
    ] {
        with_spawnable_enquiries(3, |enquiries, fleet, agent| {
            let child = test_agent(
                &fleet,
                TestAgentSpec::child("helper", &agent, agent.mailbox.home().child()),
            )
            .unwrap();
            adopt_synthetic(&enquiries, &child);
            child.report(ChildStatus::Failed(failure.clone())).unwrap();
            let error = enquiries.agent_read("helper".into()).unwrap_err();
            match failure {
                ChildFailure::Refused(_) => {
                    assert_eq!(error.reason, original.reason);
                    assert_eq!(error.context(), original.context());
                    assert_eq!(error.hints(), original.hints());
                }
                ChildFailure::Cause(cause) => {
                    assert_eq!(
                        error.reason,
                        Reason::host(&ExarchFailure::Agent(AgentFailure::ReplyFailed {
                            name: "helper".into(),
                            cause: Box::new(cause),
                        }))
                    );
                    assert_eq!(error.hints(), []);
                }
                ChildFailure::Panicked(_) => {
                    assert_eq!(
                        error.reason,
                        Reason::host(&ExarchFailure::Agent(AgentFailure::ReplyFailed {
                            name: "helper".into(),
                            cause: Box::new(HelperFailure::Panicked),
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
        let child = crate::agent::Agent::born(
            &fleet,
            crate::agent::build::Parent::Agent(&agent, agent.mailbox.home().child()),
            fleet.registry.name("helper").unwrap(),
            crate::agent::engine::Engine::Identity(Arc::new(crate::boot::test_transport())),
            &fleet.launch.recipe().template,
            Arc::new(Provider::scripted("test-model", Script::new())),
            None,
        )
        .unwrap();
        let recorder = child.recorder();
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
        assert_eq!(child.handle().0.address.queued_posts().len(), 1);
        assert_eq!(
            enquiries.call.acts.borrow().as_slice(),
            [(EnquiryAction::Message, Some("helper".into()))]
        );
        let records = crate::record::read_records(
            &enquiries
                .loan
                .get()
                .unwrap()
                .log
                .dir()
                .path()
                .join(crate::record::RECORD),
        )
        .unwrap();
        assert!(records.iter().any(|record| matches!(record, Record::Display(Display::HarnessCall { verb, failed: false, .. }) if verb == "message")));
    });
}
