//! The fold against the live run's word, line by line.

use super::Seen;
use crate::agent::testkit::{ral_call, scripted};
use crate::agent::{Admission, LaunchConfig, LaunchEngine};
use crate::app::{EXARCH, RunLock, Scratch, now_unix_ms};
use crate::bus::{Command, Read, Rewrite, Said};
use crate::host::Host;
use crate::provider::roles::Roles;
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Account, Bureau, Choice, Pick, Toolset, Tuning};
use crate::record::{
    AgentId, Birth, BirthKind, Commit, Control, Decision, Line, LocalControl, LocalRow, Memory,
    NonEmpty, PostId, RECORD, Record, Recorded, Schedule, ScheduleOrigin, Selected, Started,
    Transcript, commit_line, recover,
};
use ral_core::own::OwnDir;
use ral_core::protocol::RecordedGrants;
use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub(in crate::window) const WAIT: Duration = Duration::from_secs(20);

/// Every whole line of the log, folded, and what the lines held.
pub(in crate::window) fn folded(dir: &OwnDir) -> (Seen, Vec<Commit>) {
    let log = dir.read(RECORD).expect("the run log reads");
    let mut seen = Seen::new();
    let commits = log
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.ends_with(b"\n"))
        .flat_map(|line| seen.read(line, |_, _| {}).expect("a stored line folds"))
        .collect();
    (seen, commits)
}

/// Wait on the feed until `done` says so of the log.
fn until(host: &Host, mut done: impl FnMut(&Seen, &[Commit]) -> bool) -> (Seen, Vec<Commit>) {
    loop {
        let (seen, commits) = folded(host.run_dir());
        if done(&seen, &commits) {
            return (seen, commits);
        }
        host.feed().recv_timeout(WAIT).expect("the awaited line");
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

/// What the run said of each line since the last look is what the fold says,
/// and at this quiet point who lives is who is open.
fn agrees(dir: &OwnDir, said: &[Said]) {
    let log = dir.read(RECORD).expect("the run log reads");
    let mut lines = log.split_inclusive(|&byte| byte == b'\n');
    let mut seen = Seen::new();
    assert!(!said.is_empty());
    assert!(said.windows(2).all(|two| two[1].line == two[0].line + 1));
    for said in said {
        while seen.written().commit < said.line {
            let line = lines.next().expect("the run said of a stored line");
            drop(seen.read(line, |_, _| {}).expect("a stored line folds"));
        }
        let at = said.line;
        assert_eq!(seen.written().commit, at);
        assert_eq!(
            format!("{:?}", seen.usage()),
            format!("{:?}", said.usage),
            "line {at}"
        );
        for (&id, of) in &said.agents {
            assert!(!of.live || seen.is_open(id), "line {at}, {id:?}");
            assert_eq!(seen.recallable(id), of.recallable, "line {at}, {id:?}");
            assert_eq!(seen.pins(id), Some(&of.pins), "line {at}, {id:?}");
            assert_eq!(seen.selected(id), Some(&of.selected), "line {at}, {id:?}");
        }
    }
    for (&id, of) in &said.last().expect("not empty").agents {
        assert_eq!(of.live, seen.is_open(id), "at rest, {id:?}");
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

pub(in crate::window) fn config(run: &OwnDir, roles: Roles, bureau: Vec<Script>) -> LaunchConfig {
    LaunchConfig {
        admission: Admission::Free,
        tools: Toolset::offered(false),
        fuel: 1,
        roles,
        bureau: Arc::new(Bureau::scripted(bureau)),
        ..LaunchConfig::for_test(run)
    }
}

pub(in crate::window) fn engine(scratch: Arc<Scratch>) -> LaunchEngine {
    LaunchEngine::Identity {
        scratch,
        cwd: ral_core::host::cwd().unwrap(),
        grants: ral_core::authority::policy::GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    }
}

fn rewrite(host: &Host, agent: AgentId, rewrite: Rewrite) {
    let _ = host
        .port()
        .command(agent, Command::Rewrite(rewrite))
        .unwrap();
}

#[test]
fn the_fold_says_what_the_live_run_says() {
    let run = OwnDir::for_test("window-seen").unwrap();
    let main_id = AgentId::new(0);

    let (aide, aide_asked, aide_answers) =
        held(Reply::tool_calls(vec![ral_call("h", "exarch-agents `reply 'done'")]).input(7));
    let (waiting, main_waits, main_goes_on) = held(Reply::text("waiting").input(11));
    let (stopped, stop_asked, let_stop) = held(Reply::stopped("partial"));
    let acts = [
        "exarch-pins `set [key: 'k', body: `text [spans: [[text: 'y']]]]",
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

    let lock = RunLock::try_acquire(&run).unwrap();
    let scratch = Arc::new(Scratch::found(EXARCH, &run, lock).unwrap());
    let (host, _) = Host::start(
        config(&run, roles, vec![switched]),
        "system".into(),
        engine(scratch.clone()),
        scripted("test-model", main),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    let live = Arc::clone(&host.fleet().log);
    live.listen();
    let port = host.port();
    let submit = |agent, text: &str| {
        let _ = port.submit(agent, text.into(), None).unwrap();
    };

    // A helper, a pin and a booking; the helper owes while the job is open.
    submit(main_id, "begin");
    aide_asked.recv_timeout(WAIT).unwrap();
    main_waits.recv_timeout(WAIT).unwrap();
    let (seen, commits) = folded(&run);
    let helper = commits
        .iter()
        .map(Commit::agent)
        .find(|&id| seen.parent(id) == Some(main_id))
        .expect("a helper was born");
    assert_eq!(seen.name(helper), Some("aide-1"));
    assert!(seen.job(main_id).is_some() && !seen.at_rest(main_id));
    assert!(!seen.at_rest(helper));
    assert_eq!(seen.pins(main_id).map(BTreeMap::len), Some(1));
    main_goes_on.send(()).unwrap();
    aide_answers.send(()).unwrap();
    let (seen, _) = until(&host, |seen, commits| {
        answers(commits, main_id) == 4 && seen.at_rest(main_id) && seen.at_rest(helper)
    });
    assert_eq!(seen.job(main_id), None);
    agrees(&run, &live.said());

    // Queued words, a recall, a model change and a Stop, all while a request is out.
    submit(main_id, "two");
    stop_asked.recv_timeout(WAIT).unwrap();
    submit(main_id, "q1");
    submit(main_id, "q2");
    let (seen, _) = folded(&run);
    assert_eq!(seen.recallable(main_id), ["q1\nq2"]);
    assert_eq!(seen.queued(main_id), ["q1\nq2"]);
    assert_eq!(port.recall(main_id).unwrap(), ["q1\nq2"]);
    submit(main_id, "q3");
    let pick = Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "switched-model".into(),
            via: None,
        },
        tuning: Tuning::default(),
    };
    let _ = port.command(main_id, Command::Model(pick)).unwrap();
    let (seen, _) = folded(&run);
    assert_eq!(seen.recallable(main_id), ["q3"]);
    assert_eq!(seen.queued(main_id), ["q3", "/model switched-model"]);
    let job = seen.job(main_id).expect("a job is open");
    assert_eq!(
        port.stop(main_id, job).unwrap(),
        Some(vec!["q3".to_string()])
    );
    let_stop.send(()).unwrap();
    let (seen, _) = until(&host, |seen, _| {
        seen.at_rest(main_id)
            && seen
                .selected(main_id)
                .is_some_and(|selected| selected.model == "switched-model")
    });
    assert_eq!(seen.queued(main_id), [] as [String; 0]);
    agrees(&run, &live.said());

    // A rewind of one more turn, then a clear.
    let before = answers(&folded(&run).1, main_id);
    submit(main_id, "three");
    let (_, commits) = until(&host, |seen, commits| {
        answers(commits, main_id) > before && seen.at_rest(main_id)
    });
    let anchor = rows(&commits, main_id)
        .filter_map(|row| match row {
            Record::Transcript(Transcript::UserPrompt { turn, .. }) => Some(*turn),
            _ => None,
        })
        .last()
        .expect("a prompt was taken up");
    rewrite(&host, main_id, Rewrite::Rewind(anchor));
    let _ = until(&host, |seen, commits| {
        seen.at_rest(main_id)
            && rows(commits, main_id)
                .any(|row| matches!(row, Record::Transcript(Transcript::Rewound { .. })))
    });
    rewrite(&host, main_id, Rewrite::Clear);
    let (seen, _) = until(&host, |seen, commits| {
        seen.at_rest(main_id)
            && !seen.is_open(helper)
            && rows(commits, main_id).any(|row| matches!(row, Record::Control(Control::Cleared)))
    });
    assert_eq!(seen.pins(main_id).map(BTreeMap::len), Some(0));
    agrees(&run, &live.said());

    // `/new`, a prompt to it, and `/close`.
    let hatch = Command::Read(Read::Hatch {
        memory: Memory::Amnemon,
        name: Some("side".into()),
    });
    let _ = port.command(main_id, hatch).unwrap();
    let mut side = None;
    let (seen, commits) = until(&host, |seen, commits| {
        side = commits
            .iter()
            .map(Commit::agent)
            .find(|&id| seen.name(id) == Some("side"));
        side.is_some() && seen.at_rest(main_id)
    });
    let side = side.expect("found above");
    let born = commits
        .iter()
        .find(|commit| commit.agent() == side)
        .map(Commit::at_unix_ms)
        .unwrap();
    assert_eq!(seen.idle(side, born + 5), Duration::from_millis(5));
    assert_eq!(seen.parent(side), None);
    submit(side, "hi");
    let (seen, commits) = until(&host, |seen, commits| {
        answers(commits, side) == 1 && seen.at_rest(side)
    });
    let opened = commits
        .iter()
        .rfind(|commit| {
            commit.agent() == side
                && commit
                    .records()
                    .iter()
                    .any(|record| matches!(record.value(), Record::Control(Control::JobOpened)))
        })
        .map(Commit::at_unix_ms)
        .unwrap();
    assert_eq!(seen.idle(side, opened + 5), Duration::from_millis(5));
    agrees(&run, &live.said());
    rewrite(&host, side, Rewrite::Close);
    let _ = until(&host, |seen, _| !seen.is_open(side));
    agrees(&run, &live.said());

    // The run ends, is resumed, and goes on.
    assert_eq!(host.end(), [] as [String; 0]);
    drop((live, scratch));
    let (lock, mut tree) = crate::locked_scan(&run).unwrap().unwrap();
    let options = recover::ResumeOptions {
        now: now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
        shells: recover::Shells::Here,
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(Scratch::resumed(EXARCH, &run, lock).unwrap());
    let again = Script::new().then(Reply::text("back").input(23));
    let (host, _) = Host::resume(
        config(&run, Roles::default(), Vec::new()),
        "system".into(),
        engine(scratch),
        &scripted("test-model", again),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let live = Arc::clone(&host.fleet().log);
    live.listen();
    let before = answers(&folded(&run).1, main_id);
    let _ = host.port().submit(main_id, "again".into(), None).unwrap();
    let (seen, _) = until(&host, |seen, commits| {
        answers(commits, main_id) > before && seen.at_rest(main_id)
    });
    assert!(seen.usage().input >= 5 + 11 + 13 + 17 + 19 + 23);
    agrees(&run, &live.said());
    assert_eq!(host.end(), [] as [String; 0]);
}

/// A helper with a booking is not at rest, though it has no job and no post.
#[test]
fn a_booked_helper_is_not_at_rest() {
    let (main, child) = (AgentId::new(0), AgentId::new(1));
    let started = |name: &str| Started {
        name: name.into(),
        selected: Selected::for_test("test-model"),
        grants: RecordedGrants::default(),
        began: None,
    };
    let local = |control| Line::Local {
        agent: child,
        rows: NonEmpty::one(LocalRow::Control(control)),
    };
    let founding = Line::Decision(Decision::Found {
        started: started("main"),
        resumable: true,
        place: None,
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
    let mut seen = Seen::new();
    let read = |seen: &mut Seen, line: &Line| {
        seen.read(&[commit_line(line), b"\n".to_vec()].concat(), |_, _| {})
            .unwrap()
    };
    let _ = read(&mut seen, &founding);
    assert!(seen.at_rest(main));
    let born = read(&mut seen, &birth);
    let posted = born.iter().find(|commit| commit.agent() == child).unwrap();
    assert!(!seen.at_rest(child), "its task is pending");
    let taken = local(LocalControl::Taken {
        posts: NonEmpty::one(PostId::of(posted)),
    });
    let _ = read(&mut seen, &taken);
    assert!(seen.at_rest(child));
    assert!(!seen.at_rest(main), "a helper owes it a reply");
    let _ = read(&mut seen, &booked);
    assert!(!seen.at_rest(child));
    assert_eq!(seen.idle(child, 9), Duration::from_millis(9));
}
