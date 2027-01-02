//! The fold against the live exarchate's word, line by line.

use super::WindowLog;
use crate::agent::testkit::{ral_call, scripted};
use crate::agent::{LaunchConfig, LaunchEngine};
use crate::app::{EXARCH, ExarchateLock, Scratch, now_unix_ms};
use crate::exarchate::LineUpdate;
use crate::exarchate::UserAction;
use crate::host::Host;
use crate::provider::roles::Roles;
use crate::provider::scripted::{Reply, Script};
use crate::provider::{PickByName, ProviderSource, Toolset, Tuning};
use crate::record::{
    AgentCommand, AgentId, Birth, BirthKind, Commit, Control, Decision, Line, LocalControl,
    LocalPost, LocalRow, LocalSender, Memory, ModelSelection, NonEmpty, PostId, RECORD, Record,
    Recorded, Schedule, ScheduleOrigin, Started, Transcript, commit_line, recover,
};
use ral_core::own::OwnDir;
use ral_core::protocol::RecordedGrants;
use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub(in crate::window) const WAIT: Duration = Duration::from_secs(20);

/// Every whole line of the log, folded, and what the lines held.
pub(in crate::window) fn folded(dir: &OwnDir) -> (WindowLog, Vec<Commit>) {
    let bytes = dir.read(RECORD).expect("the log reads");
    let mut log = WindowLog::new();
    let commits = bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .flat_map(|line| log.read(line, |_, _| {}).expect("a stored line folds"))
        .collect();
    (log, commits)
}

/// Wait on the exarchate until `done` says so of the log.
fn until(
    host: &Host,
    mut done: impl FnMut(&WindowLog, &[Commit]) -> bool,
) -> (WindowLog, Vec<Commit>) {
    loop {
        let (log, commits) = folded(host.dir());
        if done(&log, &commits) {
            return (log, commits);
        }
        let read = log.written().commit;
        let deadline = Some(Instant::now() + WAIT);
        (host.directory().live())
            .wait(deadline, |live| {
                (live.cursors.written.commit > read).then_some(())
            })
            .expect("the awaited line");
    }
}

fn rows(commits: &[Commit], agent: AgentId) -> impl Iterator<Item = &Record> {
    commits
        .iter()
        .filter(move |commit| commit.agent() == agent)
        .flat_map(|commit| commit.records().iter().map(Recorded::value))
}

fn answers(commits: &[Commit], agent: AgentId) -> usize {
    rows(commits, agent)
        .filter(|row| matches!(row, Record::Transcript(Transcript::AssistantMessage { .. })))
        .count()
}

/// The fold agrees with each update. Once all have quiesced, open agents are the living ones.
fn agrees(dir: &OwnDir, said: &[LineUpdate]) {
    let log = dir.read(RECORD).expect("the log reads");
    let mut lines = log.split_inclusive(|&byte| byte == b'\n');
    let mut log = WindowLog::new();
    assert!(!said.is_empty());
    assert!(said.windows(2).all(|two| two[1].line == two[0].line + 1));
    for said in said {
        while log.written().commit < said.line {
            let line = lines.next().expect("the exarchate said of a stored line");
            drop(log.read(line, |_, _| {}).expect("a stored line folds"));
        }
        let at = said.line;
        assert_eq!(log.written().commit, at);
        assert_eq!(
            format!("{:?}", log.spent()),
            format!("{:?}", said.usage),
            "line {at}"
        );
        for (&id, of) in &said.agents {
            assert!(!of.live || log.is_open(id), "line {at}, {id:?}");
            assert_eq!(log.recallable(id), of.recallable, "line {at}, {id:?}");
            assert_eq!(log.pins(id), Some(&of.pins), "line {at}, {id:?}");
            assert_eq!(log.selected(id), Some(&of.selected), "line {at}, {id:?}");
        }
    }
    for (&id, of) in &said.last().expect("not empty").agents {
        assert_eq!(of.live, log.is_open(id), "quiesced, {id:?}");
    }
}

/// `reply`, held until released; the receiver hears the request go out.
pub(in crate::window) fn held(reply: Reply) -> (Reply, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, hears) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let reply = reply.meanwhile(move || {
        let _ = entered.send(());
        let _ = released.recv_timeout(WAIT);
    });
    (reply, hears, release)
}

pub(in crate::window) fn config(dir: &OwnDir, roles: Roles, scripts: Vec<Script>) -> LaunchConfig {
    LaunchConfig {
        tools: Toolset::offered(false),
        fuel: 1,
        roles,
        provider_source: Arc::new(ProviderSource::scripted(scripts)),
        ..LaunchConfig::for_test(dir)
    }
}

fn rewrite(host: &Host, agent: AgentId, rewrite: AgentCommand) {
    let _ = host
        .fleet()
        .exarchate
        .address(agent)
        .unwrap()
        .act(UserAction::Command(rewrite))
        .unwrap();
}

#[test]
fn the_fold_says_what_the_live_exarchate_says() {
    let dir = OwnDir::for_test("window-seen").unwrap();
    let main_id = AgentId::new(0);

    let (aide, aide_asked, aide_answers) =
        held(Reply::tool_calls(vec![ral_call("h", "exarch-agents `reply 'done'")]).input(7));
    let (waiting, main_waits, main_goes_on) = held(Reply::text("waiting").input(11));
    let (stopped, stop_asked, let_stop) = held(Reply::stopped("partial"));
    let acts = [
        "exarch-pins `set [key: 'k', body: `text [spans: [[role: `plain, text: 'y']]]]",
        "exarch-schedules `add [trigger: `after '1h', label: 'x', prompt: 'y']",
        "exarch-agents `start [prompt: 'go', name: 'aide-1', type: `amnemon, \
         grant: `inherit, model: `role 'aide']",
    ];
    let main = Script::new()
        .then(Reply::tool_calls(vec![ral_call("c", &acts.join("\n"))]).input(5))
        .then(waiting)
        .then(Reply::text("thanks").input(13))
        // The pin, left standing, draws one reminder.
        .then(Reply::text("still there"))
        .then(stopped);
    let switched = Script::new()
        .then(Reply::text("fine").input(17))
        .then(Reply::text("aside").input(19));
    let roles = Roles(BTreeMap::from([(
        "aide".into(),
        scripted("aide-model", Script::new().then(aide)),
    )]));

    let lock = ExarchateLock::try_acquire(&dir).unwrap();
    let scratch = Arc::new(Scratch::start(EXARCH, &dir, lock).unwrap());
    let (host, _) = Host::start(
        config(&dir, roles, vec![switched]),
        "system".into(),
        LaunchEngine::for_test(scratch.clone()),
        scripted("test-model", main),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    let live = Arc::clone(&host.fleet().exarchate);
    live.listen();
    let address = |agent| live.address(agent).unwrap();
    let submit = |agent, text: &str| {
        let _ = address(agent).say(text).unwrap();
    };

    // A helper, a pin and a booking; the helper owes while the job is open.
    submit(main_id, "begin");
    aide_asked.recv_timeout(WAIT).unwrap();
    main_waits.recv_timeout(WAIT).unwrap();
    let (log, commits) = folded(&dir);
    let helper = commits
        .iter()
        .map(Commit::agent)
        .find(|&id| log.parent(id) == Some(main_id))
        .expect("a helper was born");
    assert_eq!(log.name(helper), Some("aide-1"));
    assert!(log.job(main_id).is_some() && !log.is_quiesced(main_id));
    assert!(!log.is_quiesced(helper));
    assert_eq!(log.pins(main_id).map(BTreeMap::len), Some(1));
    main_goes_on.send(()).unwrap();
    aide_answers.send(()).unwrap();
    let (log, _) = until(&host, |log, commits| {
        answers(commits, main_id) == 4 && log.is_quiesced(main_id) && log.is_quiesced(helper)
    });
    assert_eq!(log.job(main_id), None);
    agrees(&dir, &live.said());

    // Queued words, a recall, a model change and a Stop, all while a request is out.
    submit(main_id, "two");
    stop_asked.recv_timeout(WAIT).unwrap();
    submit(main_id, "q1");
    submit(main_id, "q2");
    let (log, _) = folded(&dir);
    assert_eq!(log.recallable(main_id), ["q1\nq2"]);
    assert_eq!(log.queued(main_id), ["q1\nq2"]);
    assert_eq!(address(main_id).recall().unwrap(), ["q1\nq2"]);
    submit(main_id, "q3");
    let pick = PickByName {
        account: "openrouter".into(),
        model: "switched-model".into(),
        via: None,
        tuning: Tuning::default(),
    };
    let model = UserAction::Command(AgentCommand::Model(pick));
    let _ = address(main_id).act(model).unwrap();
    let (log, _) = folded(&dir);
    assert_eq!(log.recallable(main_id), ["q3"]);
    assert_eq!(log.queued(main_id), ["q3", "/model switched-model"]);
    assert!(log.waits(main_id, |sent| matches!(sent, AgentCommand::Model(_))));
    let job = log.job(main_id).expect("a job is open");
    assert_eq!(
        address(main_id).stop(job).unwrap(),
        Some(vec!["q3".to_string()])
    );
    let_stop.send(()).unwrap();
    let (log, _) = until(&host, |log, _| {
        log.is_quiesced(main_id)
            && log
                .selected(main_id)
                .is_some_and(|selected| selected.model == "switched-model")
    });
    assert_eq!(log.queued(main_id), [] as [String; 0]);
    agrees(&dir, &live.said());

    // A rewind of one more turn, then a clear.
    let before = answers(&folded(&dir).1, main_id);
    submit(main_id, "three");
    let (_, commits) = until(&host, |log, commits| {
        answers(commits, main_id) > before && log.is_quiesced(main_id)
    });
    let anchor = rows(&commits, main_id)
        .filter_map(|row| match row {
            Record::Transcript(Transcript::UserPrompt { turn, .. }) => Some(*turn),
            _ => None,
        })
        .last()
        .expect("a prompt was taken up");
    rewrite(&host, main_id, AgentCommand::Rewind(anchor));
    let _ = until(&host, |log, commits| {
        log.is_quiesced(main_id)
            && rows(commits, main_id)
                .any(|row| matches!(row, Record::Transcript(Transcript::Rewound { .. })))
    });
    rewrite(&host, main_id, AgentCommand::Clear);
    let (log, _) = until(&host, |log, commits| {
        log.is_quiesced(main_id)
            && !log.is_open(helper)
            && rows(commits, main_id).any(|row| matches!(row, Record::Control(Control::Cleared)))
    });
    assert_eq!(log.pins(main_id).map(BTreeMap::len), Some(0));
    agrees(&dir, &live.said());

    // `/new`, a prompt to it and `/dismiss`, which outlasts the resume.
    let open = AgentCommand::New {
        name: Some("side".into()),
    };
    let _ = address(main_id).act(UserAction::Command(open)).unwrap();
    let mut side = None;
    let (log, commits) = until(&host, |log, commits| {
        side = commits
            .iter()
            .map(Commit::agent)
            .find(|&id| log.name(id) == Some("side"));
        side.is_some() && log.is_quiesced(main_id)
    });
    let side = side.expect("found above");
    let last = |commits: &[Commit]| {
        let own = commits.iter().rfind(|commit| commit.agent() == side);
        own.unwrap().at_unix_ms()
    };
    assert_eq!(log.idle(side, last(&commits) + 5), Duration::from_millis(5));
    assert_eq!(log.parent(side), None);
    submit(side, "hi");
    let (log, commits) = until(&host, |log, commits| {
        answers(commits, side) == 1 && log.is_quiesced(side)
    });
    assert_eq!(log.idle(side, last(&commits) + 5), Duration::from_millis(5));
    agrees(&dir, &live.said());
    let _ = address(side).act(UserAction::Dismiss).unwrap();
    let _ = until(&host, |log, _| log.dismissed(side));
    agrees(&dir, &live.said());

    // The exarchate ends, is resumed, and goes on.
    assert_eq!(host.end(), [] as [String; 0]);
    drop((live, scratch));
    let (lock, mut tree) = crate::exarchates::locked_scan(&dir, std::time::Instant::now())
        .unwrap()
        .unwrap();
    let options = recover::ResumeOptions {
        now: now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
        shells: recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(Scratch::resumed(EXARCH, &dir, lock).unwrap());
    let again = Script::new().then(Reply::text("back").input(23));
    let (host, _) = Host::resume(
        config(&dir, Roles::default(), Vec::new()),
        "system".into(),
        LaunchEngine::for_test(scratch),
        Some(&scripted("test-model", again)),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let live = Arc::clone(&host.fleet().exarchate);
    live.listen();
    let before = answers(&folded(&dir).1, main_id);
    let _ = host
        .fleet()
        .exarchate
        .address(main_id)
        .unwrap()
        .say("again")
        .unwrap();
    let (log, _) = until(&host, |log, commits| {
        answers(commits, main_id) > before && log.is_quiesced(main_id)
    });
    assert!(log.usage().input >= 5 + 11 + 13 + 17 + 19 + 23);
    assert!(log.dismissed(side) && log.is_open(side));
    // It is woken as if nothing had been resumed: without a shell.
    let _ = live.address(side).unwrap().say("hi again").unwrap();
    let _ = until(&host, |_, commits| {
        rows(commits, side).any(|row| {
            matches!(row, Record::Transcript(Transcript::Notice { text })
                if text.contains("now woken"))
        })
    });
    agrees(&dir, &live.said());
    assert_eq!(host.end(), [] as [String; 0]);
}

/// As one is left by a stop.
#[test]
fn a_helper_with_a_timer_and_no_job_is_quiesced() {
    let (main, child) = (AgentId::new(0), AgentId::new(1));
    let started = |name: &str| Started {
        name: name.into(),
        selected: ModelSelection::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    };
    let local = |control| Line::Local {
        agent: child,
        rows: NonEmpty::one(LocalRow::Control(control)),
    };
    let starting = Line::Decision(Decision::Start {
        started: started("main"),
        tools: true,
        place: None,
        returns: false,
        machine: false,
        system: "system".into(),
    });
    let birth = Line::Decision(Decision::Birth(Birth {
        child,
        actor: main,
        started: started("aide"),
        kind: BirthKind::Helper {
            task: "task".into(),
            memory: Memory::Amnemon,
        },
        system: "system".into(),
        rows: Vec::new(),
    }));
    let booked = local(LocalControl::Scheduled {
        label: "x".into(),
        schedule: Schedule {
            prompt: "y".into(),
            trigger: "after '1h'".into(),
            cron: None,
            next_unix_ms: 1,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    });
    let mut log = WindowLog::new();
    let read = |log: &mut WindowLog, line: &Line| {
        log.read(&[commit_line(line), b"\n".to_vec()].concat(), |_, _| {})
            .unwrap()
    };
    let _ = read(&mut log, &starting);
    assert!(log.is_quiesced(main));
    let born = read(&mut log, &birth);
    let posted = born.iter().find(|commit| commit.agent() == child).unwrap();
    assert!(!log.is_quiesced(child), "its task is pending");
    let taken = local(LocalControl::Taken {
        posts: NonEmpty::one(PostId::of(posted)),
    });
    let _ = read(&mut log, &taken);
    assert!(log.is_quiesced(child));
    assert!(!log.is_quiesced(main), "a helper owes it a reply");
    let _ = read(&mut log, &booked);
    assert!(log.is_quiesced(child));
    assert_eq!(log.idle(child, 9), Duration::from_millis(9));
}

#[test]
fn a_listener_with_a_timer_and_mail_it_keeps_is_quiesced() {
    let (main, ear) = (AgentId::new(0), AgentId::new(1));
    let started = |name: &str| Started {
        name: name.into(),
        selected: ModelSelection::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    };
    let starting = Line::Decision(Decision::Start {
        started: started("main"),
        tools: false,
        place: None,
        returns: false,
        machine: false,
        system: "system".into(),
    });
    let birth = Line::Decision(Decision::Birth(Birth {
        child: ear,
        actor: main,
        started: started("ear"),
        kind: BirthKind::Listener(Box::new(crate::record::tests::listening("c0"))),
        system: "system".into(),
        rows: Vec::new(),
    }));
    let own = |control| Line::Local {
        agent: ear,
        rows: NonEmpty::one(LocalRow::Control(control)),
    };
    let booked = own(LocalControl::Scheduled {
        label: "x".into(),
        schedule: Schedule {
            prompt: "y".into(),
            trigger: "after '1h'".into(),
            cron: None,
            next_unix_ms: 1,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    });
    let sender = LocalSender::Server {
        cursor: Some("c1".into()),
    };
    let text = "event".into();
    let heard = own(LocalControl::Posted(LocalPost {
        sender,
        text,
        pictures: Vec::new(),
    }));
    let mut log = WindowLog::new();
    for line in [starting, birth, booked, heard] {
        log.read(&[commit_line(&line), b"\n".to_vec()].concat(), |_, _| {})
            .unwrap();
    }
    assert!(log.is_quiesced(ear));
}
