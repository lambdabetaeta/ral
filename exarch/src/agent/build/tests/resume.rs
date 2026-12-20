use super::*;

#[test]
fn resumed_agent_adds_only_the_fresh_shell_note() {
    let dir = tmp("resume-agent");
    let sessions = dir.make_dir("sessions").unwrap();
    let (mut log, _) = AgentLog::create(
        &sessions,
        AgentId::new(0),
        crate::record::Opening {
            parent: None,
            name: "main",
            returns: false,
            selected: &Selected::for_test("old-model"),
            system: "system",
            inherited: None,
            grants: ral_core::protocol::RecordedGrants::default(),
        },
    )
    .unwrap();
    log.append_user("before the crash".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(ChatMessage::assistant("saved answer"), None)
        .unwrap();
    let before = log.context().rendered();
    drop(log);
    let [(agent, resumed)] = <[_; 1]>::try_from(
        Agent::resume(
            launch_config(&dir, 0),
            "system".into(),
            identity_engine("resume-agent"),
            &scripted("new-model", Script::new()),
        )
        .unwrap(),
    )
    .unwrap_or_else(|roots| panic!("one open session, got {}", roots.len()));
    assert_eq!(resumed.turn, 2);
    assert!(agent.is_ready());
    let messages = agent.rendered_messages();
    assert_eq!(
        serde_json::to_vec(&messages[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
    assert_eq!(messages.len(), before.len() + 1);
    let note = messages.last().unwrap();
    assert_eq!(note.role, genai::chat::ChatRole::User);
    let text = note.content.first_text().unwrap();
    for loss in [
        "shell is fresh",
        "bindings",
        "workers",
        "cwd",
        "scratch",
        "pinned state",
        "scheduled events",
        "sub-agents",
    ] {
        assert!(text.contains(loss), "resume note must name {loss}: {text}");
    }
    let records = crate::record::read_records(&dir.path().join("sessions/0/record.jsonl")).unwrap();
    assert!(records.iter().any(|record| matches!(
        record,
        crate::record::Record::Control(crate::record::Control::SessionResumed { .. })
    )));
}

#[test]
fn resume_seeds_child_ids_past_existing_session_directories() {
    let dir = tmp("resume-id-seed");
    let sessions = dir.make_dir("sessions").unwrap();
    let (log, _) = AgentLog::create(
        &sessions,
        AgentId::new(0),
        crate::record::Opening {
            parent: None,
            name: "main",
            returns: false,
            selected: &Selected::for_test("old-model"),
            system: "system",
            inherited: None,
            grants: ral_core::protocol::RecordedGrants::default(),
        },
    )
    .unwrap();
    let sentinel = sessions.path().join("1/sentinel");
    fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    fs::write(&sentinel, b"keep").unwrap();
    drop(log);
    let (root, _) = Agent::resume(
        launch_config(&dir, 1),
        "system".into(),
        identity_engine("resume-id-seed"),
        &scripted("new-model", Script::new()),
    )
    .unwrap()
    .remove(0);
    let child = root.fresh_child().unwrap();
    assert!(child.id().get() >= 2);
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
}

#[test]
fn resumed_roots_keep_their_recorded_report_without_reporting_again() {
    use crate::record::{ChildStatus, Record, read_records};
    use ral_core::data::FOValue;
    for returns in [true, false] {
        let dir = tmp("resume-published-status");
        let sessions = dir.make_dir("sessions").unwrap();
        let (log, control) = AgentLog::create(
            &sessions,
            AgentId::new(0),
            crate::record::Opening {
                parent: None,
                name: "main",
                returns: false,
                selected: &Selected::for_test("old-model"),
                system: "system",
                inherited: None,
                grants: ral_core::protocol::RecordedGrants::default(),
            },
        )
        .unwrap();
        let status = ChildStatus::Replied(FOValue::Int { value: 1 });
        let mailbox = AgentMailbox::new(
            AgentIdentity {
                id: log.id(),
                name: "main".into(),
                log_dir: log.dir().clone(),
                started: Instant::now(),
                parent: None,
                fuel: 0,
                home: ral_core::process::SessionScope::default().child(),
                admission: Admission::Free,
                journal: log.seam().clone(),
                barrier: Arc::default(),
            },
            control,
        );
        mailbox.address().deliver_report(status.clone()).unwrap();
        drop(mailbox);
        let record = log.dir().path().join(RECORD);
        drop(log);
        let (root, _) = Agent::resume(
            LaunchConfig {
                returns,
                ..launch_config(&dir, 0)
            },
            "system".into(),
            identity_engine("resume-published-status"),
            &scripted("new-model", Script::new()),
        )
        .unwrap()
        .remove(0);
        root.address()
            .inspect(|view| {
                assert_eq!(view.report(), Some(&status));
                assert!(!view.owes());
            })
            .unwrap();
        drop(root);
        let statuses = read_records(&record)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                Record::Control(crate::record::Control::Status { status }) => Some(status),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(statuses, vec![status]);
    }
}

#[test]
fn resume_reapplies_recorded_sealed_grants_on_every_reopened_root() {
    let (_tmp, files) = two_dirs();
    let parent = Agent::for_test("system").unwrap();
    let sealed = |name: &str, file: &std::path::PathBuf| {
        let grant = format!(
            "`restrict [fs: [read: [`absolute '{}']]]",
            ral_core::path::shown(file.parent().unwrap())
        );
        let child = marshalled_child(&parent, &format!("narrow-{name}"), &grant);
        child.body.log.grants().clone()
    };
    let dir = tmp("resume-sealed-grants");
    let sessions = dir.make_dir("sessions").unwrap();
    for (id, name, file) in [(0, "main", &files[0]), (1, "second", &files[1])] {
        AgentLog::create(
            &sessions,
            AgentId::new(id),
            crate::record::Opening {
                parent: None,
                name,
                returns: false,
                selected: &Selected::for_test("old-model"),
                system: "system",
                inherited: None,
                grants: sealed(name, file),
            },
        )
        .unwrap();
    }

    let mut reopened = Agent::resume(
        launch_config(&dir, 0),
        "system".into(),
        identity_engine("resume-sealed-grants"),
        &scripted("new-model", Script::new()),
    )
    .unwrap();
    assert_eq!(reopened.len(), 2);
    for ((agent, _), [own, other]) in reopened.iter_mut().zip([[0, 1], [1, 0]]) {
        assert!(view_text(agent, &files[own]).is_ok());
        let denied = view_text(agent, &files[other]).unwrap_err();
        assert!(denied.contains("does not allow read access"), "{denied}");
    }
}
