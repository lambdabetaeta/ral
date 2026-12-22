use super::apply_model_switch;
use crate::agent::testkit;
use crate::host::Host;
use crate::port::Signal;
use crate::provider::{
    Account, Bureau, Choice, Pick, ReasoningEffort, Tuning, Via, scripted::Script, state,
};
use crate::record::Control;
use crate::record::{AgentId, Commit, Forensic, Record};
use crate::tui::app::tests::app_for_host;
use ral_core::own::OwnDir;
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

fn host(scripts: Vec<Script>) -> Host {
    let mut root = testkit::trunk(false);
    Arc::get_mut(&mut root.fleet).unwrap().launch.policy.bureau =
        Arc::new(Bureau::scripted(scripts));
    testkit::host(root)
}

fn switch_commit(host: &Host, id: AgentId, mut matches: impl FnMut(&Record) -> bool) -> Commit {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Signal::Commit(commits) = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the model command publishes its result")
            && let Some(commit) = commits.into_iter().find(|commit| {
                commit.agent() == id
                    && commit
                        .records()
                        .iter()
                        .any(|record| matches(record.value()))
            })
        {
            return commit;
        }
    }
}

fn wait_for_pick(host: &Host, id: AgentId, pick: &Pick) {
    let deadline = Instant::now() + WAIT;
    while host.port().row(id).is_none_or(|row| {
        row.selected.model != pick.choice.model
            || row.selected.account != pick.choice.account.id.as_str()
            || row.selected.via != pick.choice.via
            || row.selected.tuning != pick.tuning
    }) {
        assert!(
            Instant::now() < deadline,
            "the agent publishes its new pick"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn persistence_tracks_each_delivered_record_including_via() {
    let project = OwnDir::for_test("tui-landed-model").unwrap();
    let host = host(vec![Script::new(), Script::new()]);
    let mut app = app_for_host(&host);
    app.project = Ok((*project).clone());
    let id = app.tabs.focused();
    let first = Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "record-first".into(),
            via: Some(Via::parse("deepinfra/fp8,novita").unwrap()),
        },
        tuning: Tuning {
            effort: Some(ReasoningEffort::High),
            ..Tuning::default()
        },
    };
    apply_model_switch(&mut app, id, first.clone());
    let first_commit = switch_commit(&host, id, |record| {
        matches!(record, Record::Control(Control::ModelChanged { .. }))
    });
    wait_for_pick(&host, id, &first);
    assert!(
        !project.path().join("state.json").exists(),
        "neither asking nor publication saves a selection"
    );

    let second = Pick {
        choice: Choice {
            account: Account::built_in("deepseek"),
            model: "live-second".into(),
            via: None,
        },
        tuning: Tuning::default(),
    };
    apply_model_switch(&mut app, id, second.clone());
    let second_commit = switch_commit(&host, id, |record| {
        matches!(record, Record::Control(Control::ModelChanged { .. }))
    });
    wait_for_pick(&host, id, &second);
    assert!(!project.path().join("state.json").exists());

    app.commit(&first_commit);
    assert_eq!(
        state::load(&project),
        Some(state::State {
            provider: "openrouter".into(),
            provider_name: "openrouter".into(),
            model: "record-first".into(),
            via: first.choice.via,
        }),
        "the delivered record, not the newer live pick, decides every persisted field"
    );

    app.commit(&second_commit);
    assert_eq!(
        state::load(&project),
        Some(state::State {
            provider: "deepseek".into(),
            provider_name: "deepseek".into(),
            model: "live-second".into(),
            via: None,
        })
    );
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_model_choice_is_saved_only_after_its_line_is_certified() {
    for fails in [true, false] {
        let (mut app, _feed, root) = crate::tui::app::tests::app();
        let project = OwnDir::for_test("model-certified").unwrap();
        app.project = Ok((*project).clone());
        let id = app.tabs.focused();
        let recorder = root.seam();
        if fails {
            recorder.before_sync(|| Err(std::io::Error::other("injected sync failure")));
        }
        let line = recorder
            .emit(Forensic::Cancelled)
            .unwrap()
            .locus()
            .seq()
            .commit();
        let selected = crate::provider::Selected::for_test("exact-live-selection");
        app.commit(&Commit::placeholder(
            id,
            0,
            line,
            crate::record::NonEmpty::one(Record::Control(Control::ModelChanged { selected })),
        ));
        if fails {
            assert_eq!(state::load(&project), None);
            let shown = crate::tui::app::tests::text(&mut app, id);
            assert!(shown.contains("could not persist selection"), "{shown}");
        } else {
            assert_eq!(state::load(&project).unwrap().model, "exact-live-selection");
            recorder.assert_synced_through(line);
        }
    }
}

#[test]
fn catching_up_a_recorded_model_change_never_persists_it_as_a_live_choice() {
    use crate::port::Born;
    use crate::record::{Cursor, Resumed};
    let project = OwnDir::for_test("model-catchup-no-save").unwrap();
    let host = host(vec![Script::new()]);
    let Signal::Born(id, born) = host.feed().recv().unwrap() else {
        panic!("root birth")
    };
    let pick = Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "replayed".into(),
            via: None,
        },
        tuning: Tuning::default(),
    };
    host.port()
        .command(id, crate::port::Command::Model(pick))
        .unwrap();
    let changed = switch_commit(&host, id, |record| {
        matches!(record, Record::Control(Control::ModelChanged { .. }))
    });
    let cursor = Cursor::start().past(&changed);
    for resumed in [
        None,
        Some(Resumed {
            turn: 0,
            bytes: born.cursor.end,
        }),
    ] {
        let later = Born {
            cursor,
            resumed,
            ..born.clone()
        };
        let (mut view, _, _) = crate::tui::app::tests::app_born(&later);
        view.project = Ok((*project).clone());
        view.commit(&changed);
        assert_eq!(
            state::load(&project),
            None,
            "attachment and redelivery are not live choices"
        );
    }
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_failed_switch_saves_nothing_even_when_its_live_error_commit_is_delivered() {
    let project = OwnDir::for_test("tui-failed-model").unwrap();
    let host = host(vec![]);
    let mut app = app_for_host(&host);
    app.project = Ok((*project).clone());
    let id = app.tabs.focused();
    apply_model_switch(
        &mut app,
        id,
        Pick {
            choice: Choice {
                account: Account::built_in("openrouter"),
                model: "unbuildable".into(),
                via: Some(Via::parse("novita").unwrap()),
            },
            tuning: Tuning::default(),
        },
    );
    let commit = switch_commit(&host, id, |record| {
        matches!(record,
            Record::Forensic(Forensic::Error { text }) if text.contains("could not switch to unbuildable")
        )
    });
    app.commit(&commit);
    assert!(!project.path().join("state.json").exists());
    assert_eq!(host.end(), [] as [String; 0]);
}
