use super::*;

#[test]
fn resumed_agent_adds_only_the_fresh_shell_note() {
    let dir = tmp("resume-agent");
    let sessions = dir.make_dir("sessions").unwrap();
    let (mut log, _, _, _) = AgentLog::create(
        &sessions,
        AgentId::new(0),
        crate::record::Opening {
            parent: None,
            name: "main",
            returns: false,
            selected: &Selected::for_test("old-model"),
            system: "system",
            inherited: None,
            grants: ral_core::protocol::SealedGrants::default(),
        },
    )
    .unwrap();
    log.append_user("before the crash".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(ChatMessage::assistant("saved answer"), vec![], None)
        .unwrap();
    let before = log.context().rendered();
    drop(log);
    let [(agent, resumed)] = <[_; 1]>::try_from(
        Agent::resume(
            launch_config(&dir, 0),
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
    let (log, _, _, _) = AgentLog::create(
        &sessions,
        AgentId::new(0),
        crate::record::Opening {
            parent: None,
            name: "main",
            returns: false,
            selected: &Selected::for_test("old-model"),
            system: "system",
            inherited: None,
            grants: ral_core::protocol::SealedGrants::default(),
        },
    )
    .unwrap();
    let sentinel = sessions.path().join("1/sentinel");
    fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    fs::write(&sentinel, b"keep").unwrap();
    drop(log);
    let (root, _) = Agent::resume(
        launch_config(&dir, 1),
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
        let (log, mail, schedules, model) = AgentLog::create(
            &sessions,
            AgentId::new(0),
            crate::record::Opening {
                parent: None,
                name: "main",
                returns: false,
                selected: &Selected::for_test("old-model"),
                system: "system",
                inherited: None,
                grants: ral_core::protocol::SealedGrants::default(),
            },
        )
        .unwrap();
        let status = ChildStatus::Replied(FOValue::Int { value: 1 });
        let home = ral_core::process::DurableRoot::default().child();
        let mailbox = crate::bus::AgentMailbox::new(
            log.id(),
            home,
            log.record_emitter(),
            std::sync::Arc::default(),
            Admission::Free,
            None,
            (mail, schedules, model),
        );
        mailbox
            .try_transact(|txn| {
                txn.report(status.clone(), |_| crate::bus::Input::Human {
                    text: "unused".into(),
                    preface: None,
                })
            })
            .unwrap();
        drop(mailbox);
        let record = log.dir().path().join(RECORD);
        drop(log);
        let (root, _) = Agent::resume(
            LaunchConfig {
                returns,
                ..launch_config(&dir, 0)
            },
            identity_engine("resume-published-status"),
            &scripted("new-model", Script::new()),
        )
        .unwrap()
        .remove(0);
        assert_eq!(root.handle().status().unwrap().report, Some(status.clone()));
        assert!(!root.handle().status().unwrap().owes);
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
    let (_tmp, files, ceiling) = two_dirs();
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
        let (log, _, _, _) = AgentLog::create(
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
        drop(log);
    }

    let mut reopened = Agent::resume(
        launch_config(&dir, 0),
        LaunchEngine::Identity {
            scratch: Arc::new(
                Scratch::for_test(crate::app::EXARCH, "resume-sealed-grants").unwrap(),
            ),
            cwd: ral_core::host::cwd().unwrap(),
            grants: ceiling,
            terminal: ral_core::io::terminal::TerminalState::default(),
        },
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
