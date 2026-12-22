use crate::agent::Agent;
use crate::agent::testkit::{
    close_exchange, observe, ral_call, scripted, set_provider, single_input,
};
use crate::bus::Extra;
use crate::bus::{FleetBus, Then};
use crate::provider::scripted::{Reply, Script};
use crate::record::Status;
use crate::record::{Post, Sender};
use ral_core::data::FOValue;
use ral_core::process::SessionScope;

fn run(session: &mut Agent, source: &str, budget: u64) -> String {
    session
        .ral(&SessionScope::default().child(), source, budget)
        .text
}

fn eval(session: &mut Agent, source: &str) -> String {
    run(session, source, 5)
}

fn drive(session: Agent) -> (FleetBus, Agent) {
    (observe(&session), session)
}

fn trunk() -> (FleetBus, Agent) {
    drive(Agent::for_test("system").unwrap())
}

fn schedules(session: &Agent) -> Vec<crate::schedule::ScheduleInfo> {
    crate::agent::testkit::schedules(session)
}

fn no_children(session: &Agent) {
    assert_eq!(
        crate::agent::roster::summary(session.address(), &session.fleet).live,
        0,
    );
}

fn take_input(session: &mut Agent) -> Option<(Post, Option<Extra>)> {
    let mut hand = session.mailbox.drain();
    hand.front()?;
    let (_, unit) = hand
        .take(Then::Nothing, vec![], None)
        .unwrap()
        .expect("a posted input");
    Some(single_input(unit))
}

fn bare_grant_tags() -> impl Iterator<Item = &'static str> {
    std::iter::once("inherit").chain(crate::policy::spawn_profiles())
}

#[test]
fn unknown_grant_label_errors_before_any_enquiry_crosses() {
    let (_feed, mut session) = trunk();
    let result = eval(
        &mut session,
        r"exarch-agents `start [prompt: #'hi'#, name: 't', type: `amnemon, grant: `bogus, model: `inherit]",
    );
    for label in bare_grant_tags() {
        assert!(result.contains(label), "must name `{label}`, got: {result}");
    }
    no_children(&session);
}

#[test]
fn inherit_and_restrict_are_accepted_as_grants() {
    let (_feed, mut session) = trunk();
    for grant in ["`inherit", "`restrict [net: `offline]"] {
        let result = eval(
            &mut session,
            &format!(
                r"exarch-agents `start [prompt: #'hi'#, name: 't', type: `amnemon, grant: {grant}, model: `guess]"
            ),
        );
        assert!(
            result.contains("field \"model\"") && !result.contains("field \"grant\""),
            "{grant}: {result}"
        );
        no_children(&session);
    }
}

#[test]
fn misspelled_start_field_errors_statically_naming_the_field() {
    let (_feed, mut session) = trunk();
    let result = eval(
        &mut session,
        r"exarch-agents `start [prompt: #'hi'#, name: 't', type: `amnemon, grnat: `confined, model: `inherit]",
    );
    assert!(result.contains("no field named 'grnat'"), "{result}");
    no_children(&session);
}

fn start_child(session: &mut Agent, name: &str, prompt: &str, command: &str) -> Status<FOValue> {
    set_provider(
        session,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call("reply-1", command)])),
        ),
    );
    let result = eval(
        session,
        &format!(
            "exarch-agents `start [prompt: #'{prompt}'#, name: '{name}', type: `amnemon, grant: `inherit, model: `inherit]"
        ),
    );
    assert!(
        result.contains("live: 1"),
        "the summary must count the child: {result}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(input) = take_input(session) {
            let (
                Post {
                    sender: Sender::Report { .. },
                    ..
                },
                Some(Extra::Ended {
                    outcome: status,
                    name: from,
                    ..
                }),
            ) = input
            else {
                panic!("expected a child report");
            };
            assert_eq!(&*from, name);
            let helper = session
                .fleet
                .registry
                .resolve(name)
                .expect("the replying helper is live");
            loop {
                let (live, working) = helper
                    .inspect(|view| (view.is_live(), view.working()))
                    .unwrap();
                assert!(live, "the helper ended before resting");
                if !working {
                    return status;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the helper never rested"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the helper never reported"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn agent_full_stack_round_trip_answers_the_summary_and_parks_a_reply() {
    let (_feed, mut session) = trunk();
    let item = start_child(
        &mut session,
        "helper",
        "say hi",
        "exarch-agents `reply 'say hi'",
    );
    let notice = crate::record::notice("helper", &item, std::time::Duration::ZERO);
    assert!(notice.contains("exarch-agents `read 'helper'"), "{notice}");
    let read = eval(&mut session, "exarch-agents `read 'helper'");
    assert!(read.contains("say hi"), "{read}");
    let roster = eval(&mut session, "exarch-agents `list");
    assert!(roster.contains("replied"), "{roster}");
}

#[test]
fn agents_dismiss_joins_before_its_summary_excludes_the_helper() {
    let (_feed, mut session) = trunk();
    start_child(
        &mut session,
        "doomed",
        "reply",
        "exarch-agents `reply 'done'",
    );
    let helper = session.fleet.registry.resolve("doomed").unwrap();
    let result = eval(&mut session, "exarch-agents `dismiss 'doomed'");
    assert!(result.contains("EXIT: 0"), "{result}");
    assert!(result.contains("live: 0"), "{result}");
    assert!(!helper.is_live());
    assert!(!session.body.nursery.holds(helper.id()));
    assert!(session.fleet.registry.resolve("doomed").is_none());
}

#[test]
fn bad_cron_expr_errors_before_any_enquiry_crosses() {
    let (_feed, mut session) = trunk();
    let result = eval(
        &mut session,
        "exarch-schedules `add [trigger: `cron '* * * *', label: 'nightly', prompt: #'wake'#]",
    );
    assert!(result.contains("five fields"), "{result}");
    assert!(schedules(&session).is_empty());
}

#[test]
fn unknown_extra_spec_field_errors_statically_naming_the_field() {
    let (_feed, mut session) = trunk();
    let result = eval(
        &mut session,
        "exarch-schedules `add [trigger: `after '1s', label: 'nightly', prompt: #'wake'#, extra: 1]",
    );
    assert!(result.contains("no field named 'extra'"), "{result}");
    assert!(schedules(&session).is_empty());
}

const NIGHTLY: &str =
    "exarch-schedules `add [trigger: `after '10m', label: 'nightly', prompt: #'wake'#]";

#[test]
fn schedule_full_stack_round_trip_answers_the_table_and_posts_a_wakeup() {
    let (_feed, mut session) = trunk();
    let result = eval(
        &mut session,
        "exarch-schedules `add [trigger: `after '1s', label: 'nightly', prompt: #'wake'#]",
    );
    assert!(result.contains("EXIT: 0"), "{result}");
    assert!(result.contains("next-s"), "{result}");
    let live = schedules(&session);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].label, "nightly");
    assert!(result.contains("nightly"), "{result}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        session.fire_schedules().unwrap();
        if let Some(input) = take_input(&mut session) {
            let (
                Post {
                    sender: Sender::Wakeup { .. },
                    text,
                },
                _,
            ) = input
            else {
                panic!("expected a scheduled wakeup");
            };
            assert!(text.contains("wake"), "{text}");
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the schedule did not fire within the timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn schedule_remove_full_stack_disarms_by_label() {
    let (_feed, mut session) = trunk();
    let result = eval(&mut session, NIGHTLY);
    assert!(result.contains("EXIT: 0"), "{result}");
    assert_eq!(schedules(&session).len(), 1);
    let result = eval(&mut session, "exarch-schedules `remove 'nightly'");
    assert!(result.contains("EXIT: 0"), "{result}");
    assert!(!result.contains("nightly"), "{result}");
    assert!(schedules(&session).is_empty());
    let miss = eval(&mut session, "exarch-schedules `remove 'nightly'");
    assert!(miss.contains("EXIT: 0"), "{miss}");
}

#[test]
fn reply_full_stack_round_trip_delivers_a_structured_record_to_the_parent() {
    let (_feed, mut session) = trunk();
    start_child(
        &mut session,
        "finder",
        "find files",
        r#"let found = ["a.rs", "b.rs"]; exarch-agents `reply [files: $found]"#,
    );
    let read = eval(&mut session, "exarch-agents `read 'finder'");
    assert!(
        read.contains("files:") && read.contains("a.rs") && read.contains("b.rs"),
        "{read}"
    );
}

#[test]
fn reply_refuses_a_non_first_order_value_and_does_not_terminate() {
    let (_feed, mut session) = trunk();
    let result = eval(&mut session, "exarch-agents `reply { echo hi }");
    assert!(
        result.contains("T0074") && result.contains("data"),
        "{result}"
    );
    session.seed("reply with a value".into());
    let _exchange = session.take_exchange().expect("the seed was staged");
    let ok = eval(&mut session, "exarch-agents `reply 42");
    assert!(ok.contains("EXIT: 0"), "{ok}");
}

#[test]
fn double_reply_in_one_exchange_is_last_wins() {
    let (_feed, mut session) = trunk();
    set_provider(
        &mut session,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "c1",
                r#"exarch-agents `reply "first"; exarch-agents `reply "second""#,
            )])),
        ),
    );
    session.seed("go".into());
    session
        .address()
        .command(crate::bus::Command::Rewrite(crate::bus::Rewrite::Close))
        .unwrap();
    assert_eq!(session.run(), crate::record::Cause::Ended);
    assert_eq!(session.teardown().failures, [] as [std::string::String; 0]);
    assert!(
        session
            .address()
            .inspect(|view| {
                view.report()
                    == Some(&Status::Replied(FOValue::String {
                        value: "second".into(),
                    }))
            })
            .unwrap()
    );
}

#[test]
fn pin_read_full_stack_round_trip_returns_canonical_card_to_parent() {
    let (_feed, mut session) = trunk();
    let item = start_child(
        &mut session,
        "pinner",
        "pin and read back",
        r#"exarch-pins `set [key: "note", body: `card ["hi there"]]; exarch-agents `reply !{exarch-pins `read "note"}"#,
    );
    assert!(matches!(item, Status::Replied(_)), "{item:?}");
    let read = eval(&mut session, "exarch-agents `read 'pinner'");
    assert!(
        read.contains("`card") && read.contains("`text [spans:"),
        "{read}"
    );
}

#[test]
fn a_reply_missing_a_projected_field_is_refused_at_the_read() {
    let (_feed, mut session) = trunk();
    start_child(
        &mut session,
        "lazy",
        "reply without a verdict",
        "exarch-agents `reply [note: 'all fine']",
    );
    let result = eval(
        &mut session,
        "let r = exarch-agents `read 'lazy'\necho $r[reply][verdict]",
    );
    assert!(
        result.contains("exarch-agents: the value at `/reply` has no field \"verdict\""),
        "{result}"
    );
}

#[test]
fn pin_read_full_stack_absent_key_replies_none() {
    let (_feed, mut session) = trunk();
    let item = start_child(
        &mut session,
        "reader",
        "read an absent key",
        r#"exarch-agents `reply !{exarch-pins `read "nope"}"#,
    );
    assert!(matches!(item, Status::Replied(_)), "{item:?}");
    let read = eval(&mut session, "exarch-agents `read 'reader'");
    assert!(read.contains("reply: `none"), "{read}");
}

#[test]
fn kit_round_trip_holds_every_field_including_tags_and_notes() {
    const BUDGET: u64 = 60;
    let (_feed, mut session) = trunk();
    for source in [
        r#"exarch-tasks `add "fix the parser""#,
        r#"exarch-tasks `add "write docs""#,
        "exarch-tasks `status [id: 1, status: `doing]",
        r#"exarch-tasks `tag [id: 1, tag: "urgent"]"#,
        r#"exarch-tasks `note [id: 1, note: "blocked on review"]"#,
    ] {
        run(&mut session, source, BUDGET);
    }
    let listed = run(&mut session, "exarch-tasks `list", BUDGET);
    for field in [
        "fix the parser",
        "`doing",
        "urgent",
        "blocked on review",
        "write docs",
    ] {
        assert!(listed.contains(field), "missing {field}: {listed}");
    }
    let read = run(
        &mut session,
        r#"let [decoded-task, _] = !{tasks-decode !{exarch-pins `read "tasks"}}
           echo $decoded-task[desc]
           echo $decoded-task[status]
           echo !{intercalate "," $decoded-task[tags]}
           echo $decoded-task[notes]"#,
        BUDGET,
    );
    for field in ["fix the parser", "doing", "urgent", "blocked on review"] {
        assert!(read.contains(field), "missing {field}: {read}");
    }
}

#[test]
fn add_task_inside_a_function_body_survives_the_block_and_the_call() {
    let (_feed, mut session) = trunk();
    eval(
        &mut session,
        r#"let f = { exarch-tasks `add "inside a block" }; !{f}"#,
    );
    let listed = eval(&mut session, "exarch-tasks `list");
    assert!(listed.contains("inside a block"), "{listed}");
}

#[test]
fn sub_agent_pinning_tasks_leaves_the_parents_register_untouched() {
    let (_feed, mut session) = trunk();
    eval(&mut session, r#"exarch-tasks `add "parent task""#);
    start_child(
        &mut session,
        "tasker",
        "add a task",
        r#"exarch-tasks `add "child task"; exarch-agents `reply "done""#,
    );
    let listed = eval(&mut session, "exarch-tasks `list");
    assert!(listed.contains("parent task"), "{listed}");
    assert!(!listed.contains("child task"), "{listed}");
}

#[test]
fn an_all_done_list_stays_pinned_until_cleared() {
    let (_feed, mut session) = trunk();
    eval(&mut session, r#"exarch-tasks `add "only task""#);
    eval(&mut session, "exarch-tasks `status [id: 1, status: `done]");
    let listed = eval(&mut session, "exarch-tasks `list");
    for field in ["only task", "`done"] {
        assert!(listed.contains(field), "missing {field}: {listed}");
    }
    eval(&mut session, "exarch-tasks `clear");
    let read = eval(&mut session, r#"exarch-pins `read "tasks""#);
    assert!(read.contains("`none") && !read.contains("`some"), "{read}");
    eval(&mut session, r#"exarch-tasks `add "fresh""#);
    let listed = eval(&mut session, "exarch-tasks `list");
    for field in ["id: 1", "fresh", "`open"] {
        assert!(listed.contains(field), "missing {field}: {listed}");
    }
}

#[test]
fn a_foreign_card_under_tasks_fails_the_kit_didactically() {
    let (_feed, mut session) = trunk();
    eval(
        &mut session,
        r#"exarch-pins `set [key: "tasks", body: `card [`text [spans: [[text: "not task shaped"]]]]]"#,
    );
    let result = eval(&mut session, r#"exarch-tasks `add "x""#);
    assert!(
        result.contains("tasks: the card under the 'tasks' pin is not task-shaped"),
        "{result}"
    );
}

fn trunk_with_an_answered_prompt() -> (FleetBus, Agent) {
    let (feed, mut session) = trunk();
    close_exchange(&mut session, "first prompt", "first answer");
    (feed, session)
}

#[test]
fn a_missing_or_foreign_key_is_a_type_error_naming_it() {
    let (_feed, mut session) = trunk();
    for (call, key) in [
        ("exarch-context `evict [from: 1, to: 1]", "note"),
        ("exarch-context `evict [turns: [1], note: 'x']", "from"),
        ("exarch-transcript `grep [pattern: 'x']", "turns"),
        (
            "exarch-transcript `grep [pattern: 'x', turns: [1]]",
            "turns",
        ),
    ] {
        let result = eval(&mut session, call);
        assert!(
            !result.contains("EXIT: 0") && result.contains(key),
            "`{call}` must name `{key}`: {result}"
        );
    }
}

#[test]
fn an_eviction_answers_the_survey_it_leaves_behind() {
    let (_feed, mut session) = trunk_with_an_answered_prompt();
    close_exchange(&mut session, "second prompt", "second answer");
    let result = eval(
        &mut session,
        "exarch-context `evict [from: 1, to: 2, note: 'the old work is done']",
    );
    assert!(result.contains("EXIT: 0"), "{result}");
    assert!(result.contains("total-bytes"), "{result}");
    assert!(!result.contains("bytes-delta"), "{result}");
}

#[test]
fn transcript_answers_turn_records_with_variant_parts() {
    let (_feed, mut session) = trunk_with_an_answered_prompt();
    let result = eval(
        &mut session,
        r#"let material = exarch-transcript `read [turns: [1, 2]]
           echo !{length $material}
           echo $material[0][turn] $material[0][role]
           let msgs = $material[0][messages]
           let say-role = { |r| case $r [
             `system: { |_| echo "role=system" },
             `user: { |_| echo "role=user" },
             `assistant: { |_| echo "role=assistant" },
             `tool: { |_| echo "role=tool" },
           ] }
           let say-part = { |p| case $p [
             `text: { |[content: c]| echo "text=$c" },
             `program: { |_| echo "part=program" },
             `result: { |_| echo "part=result" },
             `reasoning: { |_| echo "part=reasoning" },
             `binary: { |_| echo "part=binary" },
             `custom: { |_| echo "part=custom" },
           ] }
           say-role $msgs[0][role]
           say-part $msgs[0][parts][0]
           let reply = $material[1][messages]
           say-role $reply[0][role]
           say-part $reply[0][parts][0]"#,
    );
    assert!(result.contains("\n2\n"), "{result}");
    assert!(result.contains("1 user"), "{result}");
    assert!(
        result.contains("role=user") && result.contains("text=first prompt"),
        "{result}"
    );
    assert!(
        result.contains("role=assistant") && result.contains("text=first answer"),
        "{result}"
    );
}

#[test]
fn transcript_read_addresses_turns_wherever_they_lie() {
    let (_feed, mut session) = trunk_with_an_answered_prompt();
    close_exchange(&mut session, "second prompt", "second answer");
    let result = eval(
        &mut session,
        r"let spanning = exarch-transcript `read [turns: [2, 3]]
           echo !{length $spanning}
           echo $spanning[0][turn] $spanning[0][role] !{length $spanning[0][messages]}
           echo $spanning[1][turn] $spanning[1][role]
           let built = exarch-transcript `read [turns: !{range 3 5}]
           echo !{length $built} $built[1][turn]",
    );
    for text in ["\n2\n", "2 assistant 1", "3 user", "2 4"] {
        assert!(result.contains(text), "missing {text:?}: {result}");
    }
}

#[test]
fn index_and_grep_answer_their_own_shapes() {
    let (_feed, mut session) = trunk_with_an_answered_prompt();
    let result = eval(
        &mut session,
        r"let listed = exarch-transcript `index
           echo $listed[0][from] $listed[0][to] $listed[0][role] $listed[0][kind]
           case $listed[0][location] [
             `resident: { |_| echo location=resident },
             `evicted: { |_| echo location=evicted },
             `withdrawn: { |_| echo location=withdrawn },
           ]
           let matched = exarch-transcript `grep [pattern: 'first (prompt|answer)', turns: `all]
           echo !{length $matched[hits]} $matched[total]
           echo hits $matched[hits][0][from] $matched[hits][1][to] $matched[hits][1][kind]
           let narrowed = exarch-transcript `grep [pattern: 'first', turns: `only [2]]
           echo $narrowed[total]
           let missed = exarch-transcript `grep [pattern: 'nothing here', turns: `only [1, 2]]
           echo $missed[total]",
    );
    assert!(
        result.contains("1 1 user own") && result.contains("location=resident"),
        "{result}"
    );
    for text in ["2 2", "hits 1 2 own", "\n1\n", "\n0\n"] {
        assert!(result.contains(text), "missing {text:?}: {result}");
    }
}

mod typed_boundaries {
    use super::super::*;
    use ral_core::data::{NotData, Opaque};
    use ral_core::fact::{DecodeCause, Found, InvalidCause, Projection, StateFailure, ValueShape};
    use ral_core::process::CancelCause;
    use ral_core::protocol::Run;
    use ral_core::shell::run::RunRequest;
    use ral_core::shell::runtime::{Break, EnquiryHandler, Escape, Stop};
    use ral_core::source::SourceOrigin;

    fn shell() -> Shell {
        let mut runtime = ral_core::test_helper::core_runtime();
        for set in crate::shell_eval::builtins::host_surface().statics {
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

    #[test]
    fn first_order_keeps_the_opaque_leaf_and_root_or_nested_position() {
        let native = Value::builtin(Arc::new(HARNESS_BUILTINS[0].clone()));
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
            let plain = error.plain();
            assert!(
                plain.contains(
                    "\nhint: the argument crosses to the host as plain data; pass no closures, handles, or environments"
                ),
                "{plain}"
            );
        }
    }

    #[test]
    fn malformed_requests_keep_the_original_decode_path() {
        let mut shell = shell();
        let word = Value::variant("remove", Some(Value::int(7)));
        let cause = DecodeFailure::new(DecodeCause::Shape {
            expected: ral_core::fact::Expected::Shape(ValueShape::String),
            found: Found::Int(7),
        })
        .payload("remove");
        let error = error(builtin_family::<Schedules>(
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
        use ral_core::data::datum::tag;

        let shell = shell();
        for grant in [
            tag("inherit", None),
            tag(
                "restrict",
                Some(FOValue::Map {
                    entries: vec![("net".into(), tag("offline", None))].into(),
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
                let word = Value::from(tag(
                    "start",
                    Some(FOValue::Map {
                        entries: vec![
                            ("prompt".into(), "hi".to_string().encode()),
                            ("name".into(), "helper".to_string().encode()),
                            ("type".into(), tag("amnemon", None)),
                            ("grant".into(), grant.clone()),
                            ("model".into(), model),
                        ]
                        .into(),
                    }),
                ));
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
                found: Found::Int(3)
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
        use ral_core::data::datum::tag;

        let shell = shell();
        let word = Value::from(tag(
            "start",
            Some(FOValue::Map {
                entries: vec![
                    ("prompt".into(), "hi".to_string().encode()),
                    ("name".into(), "helper".to_string().encode()),
                    ("type".into(), tag("amnemon", None)),
                    ("grant".into(), tag("inherit", None)),
                    ("model".into(), tag("inherit", None)),
                ]
                .into(),
            }),
        ));
        let error = error(agents(&[word], &Mooring::adrift(), &shell));
        assert_eq!(error.reason, no_enquiry_handler().reason);
        assert_eq!(error.hints(), no_enquiry_handler().hints());
    }

    #[test]
    fn spawn_grant_decode_errors_attach_verbatim_hints_only_for_agents_requests() {
        use ral_core::data::datum::tag;

        let shell = shell();
        let inherit_hint =
            "`inherit is how you decline to narrow at all; a child cannot widen its parent's grant";
        let restrict_hint = "`restrict must carry a capability record of the same shape grant [...] takes: [exec: …, fs: …, net: …, gpu: …, editor: …, shell: …], every key optional";

        let start_with_grant = |grant: FOValue| {
            Value::from(tag(
                "start",
                Some(FOValue::Map {
                    entries: vec![
                        ("prompt".into(), "hi".to_string().encode()),
                        ("name".into(), "helper".to_string().encode()),
                        ("type".into(), tag("amnemon", None)),
                        ("grant".into(), grant),
                        ("model".into(), tag("inherit", None)),
                    ]
                    .into(),
                }),
            ))
        };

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
            let error = error(agents(
                &[start_with_grant(grant)],
                &Mooring::adrift(),
                &shell,
            ));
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
            expected: Expected::Record(vec!["exec".into()]),
            found: Found::Int(7),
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
                    found: Found::Unit,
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
