use crate::agent::testkit::{
    close_exchange, observe, ral_call, schedules, scripted, set_provider, single_input,
};
use crate::agent::{Agent, roster};
use crate::bus::{FleetBus, FollowUp, PostDetail};
use crate::provider::scripted::{Reply, Script};
use crate::record::{Post, Sender, Status};
use ral_core::data::FOValue;
use ral_core::process::SessionScope;
use ral_core::test_helper::eventually;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

fn trunk() -> (FleetBus, Agent) {
    let session = Agent::for_test("system").unwrap();
    (observe(&session), session)
}

fn eval(session: &mut Agent, source: &str) -> String {
    session
        .ral(&SessionScope::default().child(), source, 60)
        .text
}

/// The text of a run which must succeed.
fn ok(session: &mut Agent, source: &str) -> String {
    let text = eval(session, source);
    assert!(text.contains("EXIT: 0"), "{source}: {text}");
    text
}

fn assert_shows(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "missing {part:?}: {text}");
    }
}

fn take_input(session: &mut Agent) -> Option<(Post, Option<PostDetail>)> {
    let mut offered = session.mailbox.drain();
    offered.front()?;
    let (_, unit) = offered.take(FollowUp::Nothing, vec![], None).unwrap()?;
    Some(single_input(unit))
}

/// Start a helper whose one program is `command`, and wait for its report.
fn report_of(session: &mut Agent, name: &str, command: &str) -> Status<FOValue> {
    let script = Script::new().then(Reply::tool_calls(vec![ral_call("reply", command)]));
    set_provider(session, scripted("test-model", script));
    let started = ok(
        session,
        &format!(
            "exarch-agents `start [prompt: 'go', name: '{name}', type: `amnemon, grant: `inherit, model: `inherit]"
        ),
    );
    assert_shows(&started, &["live: $[1]"]);
    let input = eventually(WAIT, || take_input(session)).expect("the helper reports");
    let (
        Post {
            sender: Sender::Report { .. },
            ..
        },
        Some(PostDetail::Ended {
            outcome,
            name: from,
            ..
        }),
    ) = input
    else {
        panic!("expected a child report");
    };
    assert_eq!(&*from, name);
    let helper = session.fleet.log.named(name).expect("a live helper");
    let rests = || helper.inspect(|view| !view.working()).unwrap();
    eventually(WAIT, || rests().then_some(())).expect("the helper rests");
    outcome
}

/// Every example the help gives is a request that works, on the turns it
/// names.
#[test]
fn the_context_helps_own_examples_decode() {
    let (_feed, mut session) = trunk();
    for round in 0..36 {
        close_exchange(&mut session, &format!("prompt {round}"), "noted");
    }
    let help = super::HARNESS_BUILTINS
        .iter()
        .find(|entry| entry.decl.name == "exarch-context")
        .expect("the builtin")
        .decl
        .doc;
    let mut examples: Vec<String> = Vec::new();
    let mut open = false;
    for line in help.lines() {
        if let Some(call) = line.strip_prefix("    exarch-context ") {
            examples.push(format!("exarch-context {call}"));
            open = true;
        } else if open && line.starts_with("    ") {
            let call = examples.last_mut().expect("an open example");
            call.push('\n');
            call.push_str(line);
        } else {
            open = false;
        }
    }
    assert_eq!(examples.len(), 6);
    for example in examples {
        let _ = ok(&mut session, &example);
    }
}

/// A script receives an integer where the help promises `Int`.
#[test]
fn the_contexts_numbers_are_integers() {
    let (_feed, mut session) = trunk();
    close_exchange(&mut session, "prompt", "noted");
    let sum = ok(
        &mut session,
        r#"let row = !{exarch-context `list}[0]
         let found = !{exarch-context `grep [pattern: 'prompt', over: `all]}
         let turn = !{exarch-context `read $[[from: 1, to: 1]]}[0]
         let sum = $[$row[tokens] * 0 + $found[total] + $found[hits][0][line] + $turn[turn]]
         echo "the sum is $sum""#,
    );
    assert_shows(&sum, &["the sum is 3"]);
}

/// A malformed request is refused at its call site and starts or books nothing.
#[test]
fn a_malformed_request_is_refused_where_it_is_written() {
    let (_feed, mut session) = trunk();
    for (source, names) in [
        (
            "exarch-agents `start [prompt: 'hi', name: 't', type: `amnemon, grnat: `confined, model: `inherit]",
            "no field named 'grnat'",
        ),
        (
            "exarch-schedules `add $[[trigger: `after '1s', label: 'nightly', prompt: 'wake', extra: 1]]",
            "no field named 'extra'",
        ),
        ("exarch-context `read $[[from: 1]]", "to"),
        ("exarch-context `gist $[[[from: 1, to: 2]]]", "text"),
        ("exarch-context `gist []", "the list of gists is empty"),
        (
            "exarch-context `gist $[[[from: 2, to: 1, text: 'x']]]",
            "turn span starts at 2 after its end 1",
        ),
        (
            "exarch-context `gist $[[[from: 1, to: 1, text: !{repeat $[2001] 'x'}]]]",
            "a gist's text has 2001 bytes; limit is 2000",
        ),
        ("exarch-agents `reply { echo hi }", "T0074"),
        (
            "exarch-surface `card [`measure [value: 7]]",
            "write a number as `$[5]`",
        ),
        (
            "exarch-pins `set [key: 'k', body: `measure [value: 7]]",
            "write a number as `$[5]`",
        ),
    ] {
        let result = eval(&mut session, source);
        assert!(
            !result.contains("EXIT: 0") && result.contains(names),
            "{source}: {result}"
        );
    }
    assert_eq!(roster::summary(session.address(), &session.fleet).live.0, 0);
    assert!(schedules(&session).is_empty());
}

#[test]
fn a_structured_reply_reaches_the_parent_through_its_notice_and_read() {
    let (_feed, mut session) = trunk();
    let item = report_of(
        &mut session,
        "finder",
        r#"let found = ["a.rs", "b.rs"]; exarch-agents `reply [files: $found]"#,
    );
    let notice = crate::record::notice("finder", &item, Duration::ZERO);
    assert_shows(&notice, &["exarch-agents `read 'finder'"]);
    let read = ok(&mut session, "exarch-agents `read 'finder'");
    assert_shows(&read, &["files:", "a.rs", "b.rs"]);
    assert_shows(&ok(&mut session, "exarch-agents `list"), &["replied"]);
    let result = eval(
        &mut session,
        "let r = exarch-agents `read 'finder'\necho $r[reply][verdict]",
    );
    assert_shows(
        &result,
        &["exarch-agents: the value at `/reply` has no field \"verdict\""],
    );
}

#[test]
fn a_booked_wakeup_is_tabled_then_posted() {
    let (_feed, mut session) = trunk();
    let table = ok(
        &mut session,
        "exarch-schedules `add [trigger: `after '1s', label: 'nightly', prompt: 'wake']",
    );
    assert_shows(&table, &["nightly", "next-s"]);
    session
        .body
        .schedules
        .ring("nightly", session.mailbox.address());
    let due = jiff::Timestamp::now() + Duration::from_secs(1);
    session.body.schedules.fire(&session.mailbox, due).unwrap();
    let Some((
        Post {
            sender: Sender::Wakeup { .. },
            text,
        },
        _,
    )) = take_input(&mut session)
    else {
        panic!("expected a scheduled wakeup");
    };
    assert_shows(&text, &["wake"]);
}

/// A helper's pins are its own: it reads back what it set, and `` `none `` for
/// what its parent did.
#[test]
fn a_helper_reads_its_own_pins_and_not_its_parents() {
    let (_feed, mut session) = trunk();
    ok(&mut session, r#"exarch-tasks `add "parent task""#);
    report_of(
        &mut session,
        "pinner",
        r#"exarch-pins `set [key: "note", body: `card ["hi there"]]
           exarch-agents `reply [mine: !{exarch-pins `read "note"}, theirs: !{exarch-pins `read "tasks"}]
           exarch-tasks `add "child task""#,
    );
    let read = ok(&mut session, "exarch-agents `read 'pinner'");
    assert_shows(&read, &["`card", "`text [spans:", "theirs: `none"]);
    let listed = ok(&mut session, "exarch-tasks `list");
    assert_shows(&listed, &["parent task"]);
    assert!(!listed.contains("child task"), "{listed}");
}

#[test]
fn the_task_kit_keeps_every_field_until_it_is_cleared() {
    let (_feed, mut session) = trunk();
    for source in [
        r#"let f = { exarch-tasks `add "fix the parser" }; !{f}"#,
        r#"exarch-tasks `add "write docs""#,
        "exarch-tasks `status $[[id: 1, status: `doing]]",
        r#"exarch-tasks `tag $[[id: 1, tag: "urgent"]]"#,
        r#"exarch-tasks `note $[[id: 1, note: "blocked on review"]]"#,
        "exarch-tasks `status $[[id: 2, status: `done]]",
    ] {
        ok(&mut session, source);
    }
    let first = ["fix the parser", "doing", "urgent", "blocked on review"];
    let listed = ok(&mut session, "exarch-tasks `list");
    assert_shows(&listed, &first);
    assert_shows(&listed, &["write docs", "`done"]);
    let decoded = ok(
        &mut session,
        r#"let [task, _] = !{tasks-decode !{exarch-pins `read "tasks"}}
           echo $task[desc] $task[status] !{intercalate "," $task[tags]} $task[notes]"#,
    );
    assert_shows(&decoded, &first);
    ok(&mut session, "exarch-tasks `clear");
    let read = ok(&mut session, r#"exarch-pins `read "tasks""#);
    assert!(read.contains("`none") && !read.contains("`some"), "{read}");
    ok(&mut session, r#"exarch-tasks `add "fresh""#);
    let listed = ok(&mut session, "exarch-tasks `list");
    assert_shows(&listed, &["id: $[1]", "fresh", "`open"]);
}

#[test]
fn clearing_tasks_leaves_a_card_the_kit_does_not_know() {
    let (_feed, mut session) = trunk();
    ok(
        &mut session,
        "exarch-pins `set [key: 'tasks', body: `card ['mine']]",
    );
    eval(&mut session, "exarch-tasks `clear");
    let read = ok(&mut session, "exarch-pins `read 'tasks'");
    assert_shows(&read, &["mine"]);
}

#[test]
fn the_goal_is_a_pin_until_it_is_cleared() {
    let (_feed, mut session) = trunk();
    ok(&mut session, "exarch-goal `set 'ship it'");
    let read = ok(&mut session, "exarch-pins `read 'goal'");
    assert_shows(&read, &["`some", "ship it"]);
    ok(&mut session, "exarch-goal `clear");
    let read = ok(&mut session, "exarch-pins `read 'goal'");
    assert_shows(&read, &["`none"]);
}

#[test]
fn a_foreign_card_under_tasks_fails_the_kit_didactically() {
    let (_feed, mut session) = trunk();
    ok(
        &mut session,
        r#"exarch-pins `set [key: "tasks", body: `card [`text [spans: [[text: "not task shaped"]]]]]"#,
    );
    let result = eval(&mut session, r#"exarch-tasks `add "x""#);
    assert_shows(
        &result,
        &["tasks: the card under the 'tasks' pin is not task-shaped"],
    );
}

mod typed_boundaries {
    use super::super::*;
    use ral_core::data::datum::tag;
    use ral_core::data::{NotData, Opaque};
    use ral_core::fact::{
        ActualValue, DecodeCause, InvalidCause, Projection, StateFailure, ValueShape,
    };
    use ral_core::process::CancelCause;
    use ral_core::protocol::Run;
    use ral_core::shell::run::RunRequest;
    use ral_core::shell::runtime::{Break, EnquiryHandler, Escape, Stop};
    use ral_core::source::SourceOrigin;

    fn shell() -> Shell {
        let mut runtime = ral_core::test_helper::core_runtime();
        for set in crate::shell_eval::builtins::builtins().statics {
            runtime.install_builtins(set);
        }
        Shell::fresh(runtime.into(), ral_core::test_helper::process_cwd(), true)
    }

    fn error<T>(result: Settled<T>) -> Error {
        match result {
            Err(Break::Error(error)) => error,
            _ => panic!("catchable refusal"),
        }
    }

    fn start_word(grant: FOValue, model: FOValue) -> Value {
        let entries = [
            ("prompt", "hi".to_string().encode()),
            ("name", "helper".to_string().encode()),
            ("type", tag("amnemon", None)),
            ("grant", grant),
            ("model", model),
        ]
        .map(|(key, value)| (key.into(), value));
        Value::from(tag(
            "start",
            Some(FOValue::Map {
                entries: Vec::from(entries).into(),
            }),
        ))
    }

    #[test]
    fn first_order_keeps_the_opaque_leaf_and_root_or_nested_position() {
        let native = Value::builtin(std::sync::Arc::new(HARNESS_BUILTINS[0].clone()));
        let mut shell = shell();
        let partial = ral_core::shell::load::evaluate_closed(
            &Mooring::adrift(),
            &mut shell,
            "let partial = has [:, key: 7]; return $partial",
            &SourceOrigin::named("<typed-boundary:partial>"),
            None,
        )
        .expect("a partial builtin");
        assert_eq!(partial.type_name(), "Block");
        for (value, nested) in [
            (native.clone(), false),
            (Value::list(vec![native]), true),
            (partial.clone(), false),
            (Value::list(vec![partial]), true),
        ] {
            let error = error(first_order("exarch-agents", &value));
            assert_eq!(
                error.reason,
                Reason::Invalid(Box::new(InvalidFailure::new(
                    "exarch-agents".into(),
                    InvalidCause::NonData(NotData {
                        leaf: Opaque::Block,
                        nested,
                    }),
                )))
            );
            assert_eq!(
                error.hints(),
                [Box::<str>::from(
                    "the argument crosses to the host as plain data; pass no closures, handles, or environments"
                )]
            );
            assert_eq!(error.reason.advice(), Vec::<String>::new());
        }
    }

    #[test]
    fn malformed_requests_keep_the_original_decode_path() {
        let mut shell = shell();
        let word = Value::variant("remove", Some(Value::int(7)));
        let cause = DecodeFailure::new(DecodeCause::Shape {
            expected: ral_core::fact::Expected::Shape(ValueShape::String),
            found: ActualValue::Int(7),
        })
        .payload("remove");
        let error = error(builtin_family::<SchedulesRequest>(
            &[word],
            &Mooring::adrift(),
            &mut shell,
        ));
        assert_eq!(
            error.reason,
            decode_error("exarch-schedules", ProtocolData::Request, cause).reason
        );
    }

    #[test]
    fn agents_model_failures_keep_their_path_after_inherit_and_restrict_grants() {
        let shell = shell();
        for grant in [
            tag("inherit", None),
            tag(
                "restrict",
                Some(FOValue::Map {
                    entries: vec![(
                        "deny".into(),
                        ral_core::data::datum::record_map(vec![(
                            "net".into(),
                            vec![tag("any", None)].encode(),
                        )]),
                    )]
                    .into(),
                }),
            ),
        ] {
            for (model, cause) in [
                (
                    tag("guess", None),
                    DecodeFailure::new(DecodeCause::UnknownTag {
                        tag: "guess".into(),
                        offered: vec!["inherit".into(), "role".into()],
                    }),
                ),
                (
                    tag("role", Some(String::new().encode())),
                    DecodeFailure::new(DecodeCause::host(
                        &crate::failure::DecodeRefusal::EmptyProviderRole,
                    ))
                    .payload("role"),
                ),
            ] {
                let word = start_word(grant.clone(), model);
                let error = error(agents(&[word], &Mooring::adrift(), &shell));
                assert_eq!(
                    error.reason,
                    decode_error(
                        "exarch-agents",
                        ProtocolData::Request,
                        cause.field("model").payload("start"),
                    )
                    .reason
                );
                assert_eq!(error.context(), None);
                assert_eq!(error.hints(), []);
            }
        }
    }

    struct Answers(Settled<FOValue>);
    impl EnquiryHandler for Answers {
        fn enquire(&self, _: FOValue, _: &ral_core::process::Scope) -> Settled<FOValue> {
            self.0.clone()
        }
    }

    fn enquire(answer: Settled<FOValue>) -> Settled<Value> {
        let answers = Answers(answer);
        let request = RunRequest {
            enquiry: Some(&answers),
            ..Run::captured("exarch-pins `list", SourceOrigin::named("<typed-enquiry>")).into()
        };
        shell().run(request).expect_ran().into_settled()
    }

    #[test]
    fn a_malformed_answer_keeps_answer_identity_and_its_element_path() {
        let answer = FOValue::List {
            items: vec![FOValue::Int { value: 3 }].into(),
        };
        let error = error(enquire(Ok(answer)));
        let Reason::Protocol(failure) = error.reason else {
            panic!("protocol answer failure")
        };
        let ProtocolFailure::Decode {
            kind,
            operation,
            cause,
        } = *failure
        else {
            panic!("decode failure")
        };
        assert_eq!(kind, ProtocolData::Answer);
        assert_eq!(operation, "exarch-pins");
        assert_eq!(cause.path, [Projection::Index(0usize.into())]);
        assert_eq!(
            *cause.cause,
            DecodeCause::Shape {
                expected: ral_core::fact::Expected::Shape(ValueShape::String),
                found: ActualValue::Int(3)
            }
        );
    }

    #[test]
    fn an_enquiry_preserves_existing_errors_exits_and_stops() {
        let original = Error::new(Reason::State(Box::new(StateFailure::NoEnquiryHandler)))
            .with_context("host context")
            .with_hint("situational advice");
        let got = error(enquire(Err(original.clone().into())));
        assert_eq!(got.reason, original.reason);
        assert_eq!(got.context(), original.context());
        assert_eq!(got.hints(), original.hints());
        assert!(matches!(
            enquire(Err(Escape::Exit(42).into())),
            Err(Break::Escape(Escape::Exit(42)))
        ));
        let stop = Stop {
            cause: CancelCause::TimedOut,
            owner: None,
            at: None,
        };
        assert!(matches!(
            enquire(Err(Escape::Stopped(stop).into())),
            Err(Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::TimedOut,
                ..
            })))
        ));
    }

    #[test]
    fn an_unhandled_enquiry_is_refused_before_marshalling() {
        let shell = shell();
        let word = start_word(tag("inherit", None), tag("inherit", None));
        let error = error(agents(&[word], &Mooring::adrift(), &shell));
        assert_eq!(error.reason, no_enquiry_handler().reason);
        assert_eq!(error.hints(), no_enquiry_handler().hints());
    }

    #[test]
    fn spawn_grant_decode_errors_attach_verbatim_hints_only_for_agents_requests() {
        let shell = shell();
        let inherit_hint =
            "`inherit is how you decline to narrow at all; a child cannot widen its parent's grant";
        let restrict_hint = "`restrict must carry a capability record of the same shape grant [...] takes: [allow: […], deny: […]], each side optional and over the keys read, write, run, net, gpu, editor, shell";

        for (grant, expected_hint) in [
            (tag("dangerous", None), Some(inherit_hint)),
            (tag("minimal", None), Some(inherit_hint)),
            (tag("other", None), None),
            (tag("restrict", None), Some(restrict_hint)),
            (
                tag("restrict", Some(FOValue::Int { value: 7 })),
                Some(restrict_hint),
            ),
        ] {
            let word = start_word(grant, tag("inherit", None));
            let error = error(agents(&[word], &Mooring::adrift(), &shell));
            let want: Vec<Box<str>> = expected_hint.into_iter().map(Box::<str>::from).collect();
            assert_eq!(error.hints(), want.as_slice());
            assert_eq!(error.reason.advice(), Vec::<String>::new());
            if let Some(hint) = expected_hint {
                let plain = error.plain();
                assert!(plain.contains(&format!("\nhint: {hint}")), "{plain}");
            }
        }

        let dangerous = DecodeFailure::new(DecodeCause::UnknownTag {
            tag: "dangerous".into(),
            offered: vec!["inherit".into(), "restrict".into()],
        })
        .field("grant")
        .payload("start");
        let non_map_restrict = DecodeFailure::new(DecodeCause::Shape {
            expected: Expected::Record(vec!["allow".into()]),
            found: ActualValue::Int(7),
        })
        .payload("restrict")
        .field("grant")
        .payload("start");
        assert_eq!(
            decode_error(AGENTS, ProtocolData::Request, non_map_restrict).hints(),
            [Box::<str>::from(restrict_hint)]
        );

        for (op, kind, cause) in [
            (AGENTS, ProtocolData::Answer, dangerous.clone()),
            (AGENTS, ProtocolData::HostConfig, dangerous.clone()),
            ("exarch-schedules", ProtocolData::Request, dangerous),
            (
                AGENTS,
                ProtocolData::Request,
                DecodeFailure::new(DecodeCause::MissingPayload("other".into()))
                    .field("grant")
                    .payload("start"),
            ),
            (
                AGENTS,
                ProtocolData::Request,
                DecodeFailure::new(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::List),
                    found: ActualValue::Unit,
                })
                .payload("restrict")
                .field("grant")
                .payload("start"),
            ),
        ] {
            assert_eq!(decode_error(op, kind, cause).hints(), []);
        }
    }
}
