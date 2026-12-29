//! Windows on a live run, over the pipes.

use super::messages::{Greeting, RunInfo, SHAPE, ToWindow, send, shape_of};
use super::serve::Hub;
use super::socket::{Reading, Socket};
use super::window_log::tests::{WAIT, config, folded, held};
use super::{Dial, Window, WindowEvent, next_line, transcript};
use crate::agent::testkit::{self, scripted};
use crate::agent::{Agent, LaunchConfig, LaunchEngine, SavedModel};
use crate::agent_directory::{LiveStates, LiveUpdate, SentStates, TextUpdate, Vitals};
use crate::app::{EXARCH, RunLock, Scratch, now_unix_ms};
use crate::host::Host;
use crate::picture::tests::pictured;
use crate::provider::roles::Roles;
use crate::provider::scripted::{Reply, Script};
use crate::provider::{
    Account, PickByName, ProviderSource, Tuning, UpstreamList, scripted_service, state,
};
use crate::record::recover::{self, OldShellStatus};
use crate::record::{
    AgentCommand, AgentId, AgentState, Cause, Commit, Control, Cursor, FolderChange, Forensic,
    RECORD, Record, SeedKind, Survivors, Transcript, Transient, ViewEvent, Voice,
};
use genai::chat::{ChatMessage, ContentPart};
use ral_core::own::OwnDir;
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read as _};
use std::sync::{Arc, mpsc};
use std::time::Duration;

mod rejoin;
mod replica;

/// [`Window::wait`], for no longer than a test may take.
fn next(window: &mut Window) -> WindowEvent {
    window.within(WAIT).expect("the window heard nothing")
}

/// Return events through the first for which `done` holds.
fn until(
    window: &mut Window,
    mut done: impl FnMut(&Window, &WindowEvent) -> bool,
) -> Vec<WindowEvent> {
    let mut all = Vec::new();
    loop {
        let event = next(window);
        let stop = done(window, &event);
        if let WindowEvent::Lost(why) = &event {
            assert!(stop, "lost: {why}");
        }
        assert!(
            stop || !matches!(event, WindowEvent::Ended),
            "over too soon"
        );
        all.push(event);
        if stop {
            return all;
        }
    }
}

fn ended(window: &mut Window) -> Vec<WindowEvent> {
    until(window, |_, event| matches!(event, WindowEvent::Ended))
}

fn born(window: &mut Window) -> AgentId {
    match until(window, |_, event| matches!(event, WindowEvent::Born(_))).pop() {
        Some(WindowEvent::Born(agent)) => agent,
        _ => unreachable!("`until` stops at a birth"),
    }
}

fn slices(events: &[WindowEvent]) -> impl Iterator<Item = &Commit> {
    events.iter().filter_map(|event| match event {
        WindowEvent::Slice(commit) => Some(commit),
        _ => None,
    })
}

fn backs(events: &[WindowEvent]) -> Vec<(AgentId, Vec<String>, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            WindowEvent::Back {
                agent,
                messages,
                lost,
            } => {
                let texts = messages.iter().map(ToString::to_string).collect();
                Some((*agent, texts, *lost))
            }
            _ => None,
        })
        .collect()
}

fn open_session(window: &mut Window, from: AgentId, name: &str) -> AgentId {
    let name = Some(name.into());
    window.command(from, AgentCommand::New { name });
    born(window)
}

fn scratch(run: &OwnDir) -> Arc<Scratch> {
    let lock = RunLock::try_acquire(run).unwrap();
    Arc::new(Scratch::start(EXARCH, run, lock).unwrap())
}

fn hub(host: &Host) -> Arc<Hub> {
    let provider_source = Arc::new(ProviderSource::scripted([]));
    let resumed = host.resumed().clone();
    Hub::new(
        host.directory(),
        provider_source,
        RunInfo::for_test(resumed),
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    )
}

fn named(account: &Account, model: &str, via: Option<UpstreamList>) -> PickByName {
    PickByName {
        account: account.id.as_str().into(),
        model: model.into(),
        via,
        tuning: Tuning::default(),
    }
}

fn save_in(host: &Host, project: Result<OwnDir, String>, line: u64) {
    let saved = &host.fleet().launch.policy.saved_model;
    *saved.lock_ignore_poison() = SavedModel { project, line };
}

fn start(run: &OwnDir, script: Script, scripts: Vec<Script>) -> Host {
    Host::start(
        config(run, Roles::default(), scripts),
        "system".into(),
        LaunchEngine::for_test(scratch(run)),
        scripted("test-model", script),
        RecordedGrants::default(),
        None,
    )
    .unwrap()
    .0
}

#[test]
fn a_window_that_does_not_read_holds_up_nobody_and_loses_nothing() {
    const ROUNDS: usize = 500;
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    hub.host(|dial| {
        let mut eager = Window::open(dial).unwrap();
        let mut frozen = Window::open(dial).unwrap();
        // Never read, and dropped with the run's writer stuck on it.
        let _gone = Window::open(dial).unwrap();
        let main = born(&mut eager);
        let agents = [main, open_session(&mut eager, main, "other")];

        let line = format!("{}\n", "x".repeat(2000));
        let emitters = agents.map(|agent| host.fleet().log.emitter(agent));
        let mut written = Vec::new();
        for _ in 0..ROUNDS {
            for (agent, emit) in agents.iter().zip(&emitters) {
                emit.transient(Transient::Token(line.clone()));
                let text = line.clone();
                let row = emit.emit(ViewEvent::Thinking { text }).unwrap();
                emit.transient(Transient::Boundary);
                written.push((*agent, row.locus().seq().commit()));
            }
        }
        for (emit, tail) in emitters.iter().zip(["one", "two"]) {
            emit.transient(Transient::Token(tail.into()));
        }
        let last = written.last().unwrap().1;
        let kept = (host.directory().live()).look(|live| live.agents.kept());
        let most = agents.len() * line.len();
        assert!(kept <= most, "the run keeps {kept} bytes");

        let sees_all = |window: &mut Window| {
            let events = until(window, |window, _| {
                window.log().written().commit >= last
                    && agents.iter().zip(["one", "two"]).all(|(&id, tail)| {
                        window.live_state(id).is_some_and(|now| now.answer == tail)
                    })
            });
            let mut seen: Vec<_> = slices(&events)
                .filter(|slice| {
                    (slice.records().iter()).any(|row| {
                        matches!(row.value(), Record::Display(ViewEvent::Thinking { .. }))
                    })
                })
                .map(|slice| (slice.agent(), slice.number()))
                .collect();
            // Each agent's slices keep their order; a tab that waits for its
            // birth falls behind the others.
            seen.sort_by_key(|&(agent, _)| agent);
            seen
        };
        written.sort_by_key(|&(agent, _)| agent);
        // The one is told all while the other has read nothing.
        assert_eq!(sees_all(&mut eager), written);
        assert_eq!(sees_all(&mut frozen), written);
        eager.quit();
        let _ = ended(&mut eager);
        let _ = ended(&mut frozen);
    });
}

#[test]
fn a_window_types_stops_recalls_and_quits() {
    let run = OwnDir::for_test("window-acts").unwrap();
    let (stopped, stop_asked, let_stop) = held(Reply::text("stopped"));
    let (recalled, recall_asked, let_recall) = held(Reply::text("recalled"));
    let (closed, close_asked, let_close) = held(Reply::text("closing"));
    let script = Script::new()
        .then(Reply::text("hello").input(5))
        .then(stopped)
        .then(recalled)
        .then(closed);
    let host = start(&run, script, Vec::new());
    let hub = hub(&host);
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let mut other = Window::open(dial).unwrap();
        let main = born(&mut window);
        assert_eq!(born(&mut other), main);

        window.post(main, "one");
        let _ = until(&mut window, |window, _| {
            window.log().usage().input > 0 && window.log().at_rest(main)
        });

        // The unfinished text, as it grows.
        let emit = host.fleet().log.emitter(main);
        for (delta, whole) in [("par", "par"), ("tial", "partial")] {
            emit.transient(Transient::Token(delta.into()));
            let _ = until(&mut window, |window, _| {
                window
                    .live_state(main)
                    .is_some_and(|now| now.answer == whole)
            });
        }

        // Stop, twice, with a prompt queued, which comes back once.
        window.post(main, "hold");
        stop_asked.recv_timeout(WAIT).unwrap();
        window.post(main, "queued");
        let _ = until(&mut window, |window, _| {
            window.log().job(main).is_some() && window.log().recallable(main) == ["queued"]
        });
        window.stop(main);
        window.stop(main);
        let events = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Back { .. })
        });
        assert_eq!(backs(&events), [(main, vec!["queued".to_owned()], false)]);
        let_stop.send(()).unwrap();
        let after = until(&mut window, |window, _| window.log().at_rest(main));
        assert_eq!(backs(&after), []);

        window.post(main, "again");
        recall_asked.recv_timeout(WAIT).unwrap();
        window.post(main, "taken back");
        let _ = until(&mut window, |window, _| {
            window.log().recallable(main) == ["taken back"]
        });
        window.recall(main);
        let events = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Back { .. })
        });
        assert_eq!(
            backs(&events),
            [(main, vec!["taken back".to_owned()], false)]
        );
        let_recall.send(()).unwrap();

        // A tab opens once its birth is certified.
        let side = open_session(&mut window, main, "side");
        let birth = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Slice(_))
        });
        assert!(slices(&birth).all(|slice| window.certified(slice.number())));

        // A post whose session is closed under it goes back to who sent it.
        window.post(side, "busy");
        close_asked.recv_timeout(WAIT).unwrap();
        let _ = born(&mut other);
        other.command(side, AgentCommand::Close);
        let _ = until(&mut other, |other, _| {
            other.log().queued(side) == ["/close"]
        });
        window.post(side, "too late");
        let _ = until(&mut window, |window, _| {
            window.log().queued(side) == ["/close", "too late"]
        });
        window.command(side, AgentCommand::New { name: None });
        let _ = until(&mut window, |window, _| {
            window.log().queued(side).len() == 3
        });
        let_close.send(()).unwrap();
        let events = until(&mut window, |window, event| {
            let back = matches!(event, WindowEvent::Back { .. });
            let queued = window.log().queued(side).contains(&"too late".into());
            // Beside the post itself, where that is not certified yet.
            assert!(back || queued || window.unsettled().contains(&"too late".into()));
            back
        });
        assert_eq!(backs(&events), [(side, vec!["too late".to_owned()], true)]);
        let _ = until(
            &mut window,
            |_, event| matches!(event, WindowEvent::Declined { why, .. } if why.contains("/new")),
        );

        let line = window.log().written().commit;
        let mut told = Vec::new();
        transcript(dial, main, line, |slice| {
            told.push(slice.number());
            Ok(())
        })
        .unwrap();
        let mine: Vec<_> = folded(&run)
            .1
            .iter()
            .filter(|slice| slice.agent() == main && slice.number() <= line)
            .map(Commit::number)
            .collect();
        assert_eq!(told, mine);

        window.quit();
        assert_eq!(backs(&ended(&mut window)), []);
        assert_eq!(backs(&ended(&mut other)), []);
        assert!(matches!(next(&mut window), WindowEvent::Ended));
        window.post(main, "after");
        assert!(matches!(
            next(&mut window),
            WindowEvent::Declined { back: Some(back), .. } if back.text == "after"
        ));
    });
}

/// Which agents are born in a new window, and each one's slices and resume mark.
fn late(dial: &Dial<'_>) -> BTreeMap<AgentId, (usize, Vec<bool>)> {
    let mut window = Window::open(dial).unwrap();
    let mut shown = BTreeMap::<AgentId, (usize, Vec<bool>)>::new();
    let mut resumed = BTreeMap::new();
    while !window.caught_up() {
        match next(&mut window) {
            WindowEvent::Born(agent) => {
                let _ = shown.insert(agent, (0, Vec::new()));
            }
            WindowEvent::Resumed(agent, at) => {
                let _ = resumed.insert(agent, at);
                let slices = shown[&agent].1.len();
                shown.get_mut(&agent).unwrap().0 = slices;
            }
            WindowEvent::Slice(slice) => {
                let since = resumed
                    .get(&slice.agent())
                    .is_some_and(|at| slice.bytes().end > at.bytes);
                if let Some((_, slices)) = shown.get_mut(&slice.agent()) {
                    slices.push(since);
                }
            }
            _ => {}
        }
    }
    shown
}

#[test]
fn a_late_window_hears_no_birth_of_a_closed_session_and_where_the_run_was_resumed() {
    let run = OwnDir::for_test("window-late").unwrap();
    let host = start(&run, Script::new(), Vec::new());
    let first = hub(&host);
    let (main, kept) = first.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let main = born(&mut window);
        let shut = open_session(&mut window, main, "shut");
        let kept = open_session(&mut window, main, "kept");
        window.command(shut, AgentCommand::Close);
        let _ = until(
            &mut window,
            |_, event| matches!(event, WindowEvent::Gone(agent, _) if *agent == shut),
        );
        let shown = late(dial);
        assert!(shown.keys().copied().eq(vec![main, kept]), "{shown:?}");
        (main, kept)
    });
    drop(first);
    assert_eq!(host.end(), [] as [String; 0]);

    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let options = recover::ResumeOptions {
        now: now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: None::<(SeedKind, String)>,
        shells: OldShellStatus::Here,
    };
    let admitted = crate::runs::admit_resume(&mut tree, &options).unwrap();
    // The first life's scratch is still in the run's folder.
    let elsewhere = OwnDir::for_test("window-late-again").unwrap();
    let (host, _) = Host::resume(
        config(&run, Roles::default(), vec![Script::new(), Script::new()]),
        "system".into(),
        LaunchEngine::for_test(scratch(&elsewhere)),
        Some(&scripted("test-model", Script::new())),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let second = hub(&host);
    second.host(|dial| {
        let shown = late(dial);
        assert!(shown.keys().copied().eq(vec![main, kept]), "{shown:?}");
        for (agent, (before, since)) in shown {
            assert!(before > 0 && before < since.len(), "{agent}: {since:?}");
            let marked: Vec<_> = (0..since.len()).map(|at| at >= before).collect();
            assert_eq!(since, marked, "{agent}");
        }
    });
}

#[test]
fn a_late_window_hands_out_the_past_as_it_reads_it() {
    let host = testkit::host(testkit::trunk(false));
    let (directory, run) = (host.directory(), host.run_dir());
    let ([main, shut, kept, later], (reach, open)) = hub(&host).host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let main = born(&mut window);
        let shut = open_session(&mut window, main, "shut");
        let kept = open_session(&mut window, main, "kept");
        window.command(shut, AgentCommand::Close);
        let _ = until(
            &mut window,
            |_, event| matches!(event, WindowEvent::Gone(agent, _) if *agent == shut),
        );
        let standing = directory.standing().unwrap();
        let later = open_session(&mut window, main, "later");
        ([main, shut, kept, later], standing)
    });
    assert_eq!(open, BTreeSet::from([main, kept]));
    // A run that is ending hides nobody.
    directory.end_run();
    let open_at_the_end = directory.standing().unwrap().1;
    assert_eq!(open_at_the_end, BTreeSet::from([main, kept, later]));

    let of_main: Vec<_> = (folded(run).1.iter())
        .filter(|slice| slice.agent() == main && slice.number() <= reach.written.commit)
        .map(Commit::number)
        .collect();
    let read = *of_main.last().unwrap();
    assert!(read < reach.written.commit);
    let record = run.read(RECORD).unwrap();
    let lines: Vec<_> = record.split_inclusive(|&byte| byte == b'\n').collect();
    let (early, rest) = lines.split_at(usize::try_from(read).unwrap());
    let (mut said, mut rest) = (Vec::new(), rest.concat());
    let greeting = Greeting {
        written: reach.written,
        certified: reach.certified.commit,
        open,
        ..said_greeting()
    };
    send(&mut said, &ToWindow::Greeting(greeting)).unwrap();
    said.extend(early.concat());
    let last = u64::try_from(lines.len()).unwrap();
    send(&mut rest, &ToWindow::Certified(last)).unwrap();
    // The rest is sent once `gate` goes.
    let (until_then, gate) = std::io::pipe().unwrap();
    let input = std::io::Cursor::new(said)
        .chain(until_then)
        .chain(std::io::Cursor::new(rest));
    let mut window = Window::on((Box::new(input), Box::new(std::io::sink())), None).unwrap();

    let mut events = until(&mut window, |window, _| {
        window.log().written().commit == read && window.events.is_empty()
    });
    assert!(matches!(events[0], WindowEvent::Born(agent) if agent == main));
    let heard = slices(&events).filter(|slice| slice.agent() == main);
    assert!(heard.map(Commit::number).eq(of_main));

    drop(gate);
    events.extend(until(
        &mut window,
        |_, event| matches!(event, WindowEvent::Born(agent) if *agent == later),
    ));
    assert!(
        window.certified(last),
        "it was born before its birth was certified"
    );
    let births = events.iter().filter_map(|event| match event {
        WindowEvent::Born(agent) => Some(*agent),
        _ => None,
    });
    assert!(births.eq([main, kept, later]));
    let told: BTreeSet<_> = slices(&events).map(Commit::agent).collect();
    assert_eq!(told, BTreeSet::from([main, shut, kept]));
}

/// No line says that a root was cut.
#[test]
fn a_late_window_opens_no_tab_for_a_root_that_was_cut() {
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let main = born(&mut window);
        let cut = open_session(&mut window, main, "cut");
        host.fleet().log.exit_root(cut, Cause::Cancelled);
        let _ = until(
            &mut window,
            |_, event| matches!(event, WindowEvent::Gone(agent, _) if *agent == cut),
        );
        assert!(window.log().is_open(cut));
        assert!(late(dial).keys().copied().eq([main]));
    });
}

#[test]
fn a_second_recall_is_sent_though_the_first_is_not_yet_certified() {
    let mut agent = testkit::trunk(false);
    let id = agent.id();
    let directory = crate::agent_directory::AgentDirectory::new(agent.fleet.log.clone());
    let provider_source = Arc::new(ProviderSource::scripted([]));
    let run_info = RunInfo::for_test(BTreeMap::new());
    let hub = Hub::new(
        directory,
        provider_source,
        run_info,
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        assert_eq!(born(&mut window), id);
        window.post(id, "go");
        let _ = until(&mut window, |window, _| {
            window.log().recallable(id) == ["go"]
        });
        let _exchange = testkit::take_job(&mut agent.mailbox).expect("the prompt");
        agent.emitter().certify().unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let mut held = Some(held);
        for word in ["first", "second"] {
            window.post(id, word);
            let _ = until(&mut window, |window, _| {
                window.log().recallable(id) == [word]
            });
            if let Some(held) = held.take() {
                agent.emitter().certify().unwrap();
                agent
                    .emitter()
                    .before_sync(move || held.recv_timeout(WAIT).map_err(std::io::Error::other));
            }
            window.recall(id);
            let _ = until(&mut window, |window, _| {
                window.log().recallable(id).is_empty()
            });
        }
        release.send(()).unwrap();
        let mut events = Vec::new();
        while backs(&events).len() < 2 {
            events.push(next(&mut window));
        }
        let back = |word: &str| (id, vec![word.to_owned()], false);
        assert_eq!(backs(&events), [back("first"), back("second")]);
    });
}

#[test]
fn pictures_come_back_whole_from_a_recall_a_stop_and_a_refusal() {
    let mut agent = testkit::trunk(false);
    let id = agent.id();
    let directory = crate::agent_directory::AgentDirectory::new(agent.fleet.log.clone());
    let hub = Hub::new(
        directory,
        Arc::new(ProviderSource::scripted([])),
        RunInfo::for_test(BTreeMap::new()),
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    let messages = |window: &mut Window| {
        let events = until(window, |_, event| matches!(event, WindowEvent::Back { .. }));
        match events.into_iter().next_back() {
            Some(WindowEvent::Back { messages, .. }) => messages,
            _ => unreachable!("waited for it"),
        }
    };
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        assert_eq!(born(&mut window), id);
        window.post(id, "go");
        let _ = until(&mut window, |window, _| {
            window.log().recallable(id) == ["go"]
        });
        let _exchange = testkit::take_job(&mut agent.mailbox).expect("the prompt");
        agent.emitter().certify().unwrap();
        let sent = [pictured("first", &[10]), pictured("", &[20])];
        for message in &sent {
            window.post(id, message.clone());
        }
        let _ = until(&mut window, |window, _| {
            window.log().recallable(id).len() == 2
        });
        window.recall(id);
        assert_eq!(messages(&mut window), sent);
        window.post(id, sent[0].clone());
        let _ = until(&mut window, |window, _| {
            window.log().recallable(id).len() == 1
        });
        window.stop(id);
        assert_eq!(messages(&mut window), sent[..1]);

        let crowded = pictured("five", &[1, 2, 3, 4, 5]);
        window.post(id, crowded.clone());
        let events = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Declined { .. })
        });
        assert!(matches!(
            events.last(),
            Some(WindowEvent::Declined { back: Some(back), .. }) if *back == crowded
        ));
    });
}

#[test]
fn the_run_saves_a_landed_switch_and_says_when_it_cannot() {
    let account = Account::of_service(scripted_service());
    let project = OwnDir::for_test("window-project").unwrap();
    for saved in [Ok(project.clone()), Err("no project here".to_owned())] {
        let run = OwnDir::for_test("window-model").unwrap();
        let host = start(&run, Script::new(), vec![Script::new()]);
        let fails = saved.is_err();
        save_in(&host, saved, 0);
        hub(&host).host(|dial| {
            let mut window = Window::open(dial).unwrap();
            let main = born(&mut window);
            window.model(main, named(&account, "other-model", None));
            let events = until(&mut window, |_, event| {
                matches!(event, WindowEvent::Slice(slice) if slice.records().iter().any(|row| {
                    matches!(row.value(), Record::Control(Control::ModelChanged { .. }))
                }))
            });
            let trouble = |event: &WindowEvent| {
                matches!(event, WindowEvent::Trouble(why) if why.contains("no project here"))
            };
            if fails {
                if !events.iter().any(trouble) {
                    let _ = until(&mut window, |_, event| trouble(event));
                }
            } else {
                let saved = || state::load(&project).filter(|saved| saved.model == "other-model");
                ral_core::test_helper::eventually(WAIT, saved).expect("it is saved");
            }
            window.quit();
            let _ = ended(&mut window);
        });
    }
}

#[test]
fn a_switch_is_not_saved_over_a_later_lines() {
    let account = Account::of_service(scripted_service());
    let project = OwnDir::for_test("window-later").unwrap();
    let run = OwnDir::for_test("window-later-model").unwrap();
    let host = start(&run, Script::new(), vec![Script::new()]);
    save_in(&host, Ok(project.clone()), u64::MAX);
    hub(&host).host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let main = born(&mut window);
        window.model(main, named(&account, "other-model", None));
        // Taken after the switch is done with.
        window.command(main, AgentCommand::Context);
        let _ = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Slice(slice) if slice.records().iter().any(|row| {
                matches!(row.value(), Record::Display(ViewEvent::Readout { .. }))
            }))
        });
        assert_eq!(state::load(&project), None);
        window.quit();
        let _ = ended(&mut window);
    });
}

#[test]
fn the_run_saves_nothing_of_a_failed_switch() {
    let account = Account::built_in("openrouter");
    let project = OwnDir::for_test("window-failed-switch").unwrap();
    let run = OwnDir::for_test("window-failed-model").unwrap();
    let host = start(&run, Script::new(), Vec::new());
    save_in(&host, Ok(project.clone()), 0);
    hub(&host).host(|dial| {
        let mut window = Window::open(dial).unwrap();
        let main = born(&mut window);
        let via = UpstreamList::parse("novita").unwrap();
        window.model(main, named(&account, "unbuildable", Some(via)));
        let _ = until(&mut window, |_, event| {
            matches!(event, WindowEvent::Declined { why, .. } if why.contains("unbuildable"))
                || matches!(event, WindowEvent::Slice(slice) if slice.records().iter().any(|row| {
                    matches!(row.value(), Record::Forensic(Forensic::Error { text })
                        if text.contains("could not switch to unbuildable"))
                }))
        });
        assert_eq!(state::load(&project), None);
        window.quit();
        let _ = ended(&mut window);
    });
}

/// Whatever else it says, so that both numbers can be told.
#[test]
fn a_window_of_another_shape_is_greeted_and_then_left() {
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    let hello = |hello: &str| {
        let mut said = Vec::new();
        let served = hub.serve(format!("{hello}\n").as_bytes(), &mut said, true);
        served.map(|()| said)
    };
    let said = hello(r#"{"hello":{"shape":0,"a_word_of_then":1}}"#).unwrap();
    assert_eq!(said.split(|byte| *byte == b'\n').count(), 2);
    super::greeted(said).unwrap();
    hello("{\"quit\":{}}").unwrap_err();

    let other = br#"{"greeting":{"shape":0,"a_word_of_then":1}}"#;
    let refused = super::greeted(other.to_vec()).err().unwrap().to_string();
    assert!(refused.contains("(shape 0, here"), "{refused}");
}

/// Every agent has ended by then, and none is left whose fault would say it.
#[test]
fn a_last_sync_that_fails_is_told_before_the_end() {
    over_agent(|agent, _, mut window, _| {
        let run = &agent.fleet.log;
        run.before_sync(|| Err(std::io::Error::other("the disk is full")));
        let _ = testkit::end_uncertified(agent);
        let events = ended(&mut window);
        let troubles = events.iter().filter_map(|event| match event {
            WindowEvent::Trouble(why) => Some(why),
            _ => None,
        });
        let [why] = troubles.collect::<Vec<_>>()[..] else {
            panic!("it is told once")
        };
        assert!(why.contains("the disk is full"), "{why}");
    });
}

/// A greeting, as a run says it.
fn said_greeting() -> Greeting {
    Greeting {
        shape: SHAPE,
        now: 1,
        run_info: RunInfo::for_test(BTreeMap::new()),
        session: None,
        written: Cursor::start(),
        certified: 0,
        open: BTreeSet::new(),
        troubles: 0,
        agreed: false,
    }
}

#[test]
fn a_wait_ends_in_time_whatever_else_is_heard() {
    let (input, mut to_window) = std::io::pipe().unwrap();
    send(&mut to_window, &ToWindow::Greeting(said_greeting())).unwrap();
    let ends: super::Ends = (Box::new(input), Box::new(std::io::sink()));
    let mut window = Window::on(ends, None).unwrap();
    let (stop, stopped) = mpsc::channel::<()>();
    let talking = std::thread::spawn(move || {
        while stopped.recv_timeout(Duration::from_millis(20)).is_err() {
            // Of an agent not born here, so that it is no event.
            let update = LiveUpdate {
                agent: AgentId::new(7),
                answer: TextUpdate::default(),
                thought: TextUpdate::default(),
                vitals: Vitals {
                    state: AgentState::Ready,
                    since: 1,
                    streamed: 0,
                    silent: None,
                    fault: None,
                    gone: None,
                },
            };
            send(&mut to_window, &ToWindow::LiveUpdate(update)).unwrap();
        }
    });
    let (heard, hearing) = mpsc::channel();
    std::thread::spawn(move || {
        let nothing = window.within(Duration::from_millis(200)).is_none();
        heard.send((nothing, window)).unwrap();
    });
    let (nothing, _window) = hearing
        .recv_timeout(Duration::from_secs(5))
        .expect("a limit");
    assert!(nothing);
    stop.send(()).unwrap();
    talking.join().unwrap();
}

/// It may greet whoever only looks, and say nothing to a window.
#[test]
fn a_run_that_greets_no_window_is_waited_for_only_so_long() {
    ral_core::isolated!(
        a_run_that_greets_no_window_is_waited_for_only_so_long,
        || {
            const RUN: &str = "2026-12-24-101502-4711";
            let state = tempfile::tempdir().unwrap();
            // SAFETY: the test has a process of its own.
            unsafe { std::env::set_var("XDG_STATE_HOME", state.path()) };
            let socket = Socket::bind(EXARCH, RUN).unwrap();
            let listener = socket.listener().unwrap();
            std::thread::spawn(move || {
                // Kept, so that they are silent and not ended.
                let _silent: Vec<_> = std::iter::from_fn(|| {
                    let (mut stream, _) = listener.accept().ok()?;
                    let mut hello = String::new();
                    BufReader::new(Reading(&stream))
                        .read_line(&mut hello)
                        .unwrap();
                    if shape_of(hello.as_bytes()) == Some(0) {
                        send(&mut stream, &ToWindow::Greeting(said_greeting())).unwrap();
                    }
                    Some(stream)
                })
                .collect();
            });
            let (told, telling) = mpsc::channel();
            std::thread::spawn(move || told.send(super::dissolve(EXARCH, RUN)));
            let told = telling.recv_timeout(Duration::from_secs(20));
            let why = told.expect("a limit").unwrap_err();
            assert!(why.contains("no greeting in 2 s"), "{why}");
        }
    );
}

/// A window on the run of an agent whose log and stream the test writes.
fn over_agent(body: impl FnOnce(&mut Agent, &Dial<'_>, Window, AgentId)) {
    let mut agent = testkit::trunk(false);
    let id = agent.id();
    let directory = crate::agent_directory::AgentDirectory::new(agent.fleet.log.clone());
    let provider_source = Arc::new(ProviderSource::scripted([]));
    let run_info = RunInfo::for_test(BTreeMap::new());
    let hub = Hub::new(
        directory,
        provider_source,
        run_info,
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        assert_eq!(born(&mut window), id);
        body(&mut agent, dial, window, id);
    });
}

fn answer(agent: &mut Agent, thought: &str, prose: &str) {
    let message = ChatMessage::assistant(vec![
        ContentPart::ReasoningContent(thought.into()),
        ContentPart::Text(prose.into()),
    ]);
    agent
        .body
        .log
        .append_assistant(message, None, None)
        .unwrap();
}

#[test]
fn an_answer_and_the_end_of_its_unfinished_texts_are_one_event() {
    over_agent(|agent, _, mut window, id| {
        let turns = [("hm ", "One. ", "Two."), ("again ", "Three ", "tail")];
        // Of the prose and of the thoughts: all that will be said.
        let said = ["One. Two.Three tail", "hm then again then "];
        let mut logged = [String::new(), String::new()];
        let mut shown = [0, 0];
        let mut check = |window: &Window, event: &WindowEvent| {
            if let WindowEvent::Slice(commit) = event {
                for row in commit.records() {
                    if let Record::Transcript(Transcript::AssistantMessage { message, .. }) =
                        row.value()
                    {
                        logged[0].push_str(&crate::record::prose(message).unwrap());
                        for part in &message.content {
                            if let ContentPart::ReasoningContent(text) = part {
                                logged[1].push_str(text);
                            }
                        }
                    }
                }
            }
            let now = window.live_state(id);
            let open = now.map_or(["", ""], |now| [&*now.answer, &*now.thought]);
            for lane in 0..2 {
                let seen = format!("{}{}", logged[lane], open[lane]);
                assert!(said[lane].starts_with(&seen), "twice: {seen:?}");
                assert!(seen.len() >= shown[lane], "gone: {seen:?}");
                shown[lane] = seen.len();
            }
            logged == said
        };
        let mut done = false;
        for (thought, first, rest) in turns {
            agent
                .body
                .log
                .append_user("go".into(), Voice::Human)
                .unwrap();
            let thought = format!("{thought}then ");
            agent
                .emitter()
                .transient(Transient::Thinking(thought.clone()));
            agent.emitter().transient(Transient::Token(first.into()));
            agent.emitter().transient(Transient::Token(rest.into()));
            while let Some(event) = window.within(Duration::from_millis(1)) {
                done = check(&window, &event);
            }
            answer(agent, &thought, &format!("{first}{rest}"));
            agent.emitter().transient(Transient::Boundary);
        }
        while !done {
            let event = next(&mut window);
            done = check(&window, &event);
        }
    });
}

#[test]
fn a_late_window_is_not_misled_by_an_old_line_like_the_unfinished_one() {
    over_agent(|agent, dial, mut eager, id| {
        agent
            .body
            .log
            .append_user("go".into(), Voice::Human)
            .unwrap();
        agent.emitter().transient(Transient::Token("same".into()));
        answer(agent, "", "same");
        agent.emitter().transient(Transient::Boundary);
        agent.emitter().transient(Transient::Token("same".into()));
        let unfinished = |window: &Window| {
            let now = window.live_state(id);
            now.is_some_and(|now| now.answer == "same")
        };
        let _ = until(
            &mut eager,
            |_, event| matches!(event, WindowEvent::Slice(slice) if slice.answers()),
        );
        let _ = until(&mut eager, |window, _| unfinished(window));
        let mut late = Window::open(dial).unwrap();
        let _ = until(&mut late, |window, _| {
            window.caught_up() && unfinished(window)
        });
    });
}

#[test]
fn a_helpers_failed_teardown_is_news_and_its_panic_alone_is_not() {
    let [root, quiet, failed] = [0, 1, 2].map(AgentId::new);
    let mut live_states = LiveStates::default();
    live_states.born(root, true, 0);
    live_states.born(quiet, false, 0);
    live_states.born(failed, false, 0);
    let panic = || Cause::Panicked("boom".into());
    let died = |failures| Transient::Died {
        reason: panic(),
        fault: None,
        failures,
    };
    live_states.hear(root, died(Vec::new()), 0);
    live_states.hear(quiet, died(Vec::new()), 0);
    live_states.hear(failed, died(vec!["not certified ended".into()]), 0);
    let gone: Vec<_> = (live_states.changed(&mut SentStates::default()).into_iter())
        .map(|state| (state.agent, state.vitals.gone.unwrap()))
        .collect();
    assert_eq!(
        gone,
        [
            (root, vec![panic().explain()]),
            (quiet, Vec::new()),
            (failed, vec!["not certified ended".into()]),
        ]
    );
}

#[test]
fn an_opening_is_a_window_once_greeted_and_is_notified_of_all_it_hears_and_of_the_end() {
    let (tell, told) = mpsc::channel();
    let notify = move || {
        let _ = tell.send(());
    };
    let (begin, begins) = mpsc::channel::<()>();
    let starting = move || {
        begins.recv().unwrap();
        let project = OwnDir::for_test("window-opening").unwrap();
        Ok((testkit::host(testkit::trunk(false)), project.clone()))
    };
    let opening = Box::new(super::scripted(starting, notify).unwrap());
    let opening = opening.poll().map(drop).unwrap_err();
    begin.send(()).unwrap();
    told.recv_timeout(WAIT).expect("told of the greeting");
    let mut window = opening.poll().map_err(drop).unwrap().unwrap();
    loop {
        while let Some(event) = window.within(Duration::ZERO) {
            match event {
                WindowEvent::Born(_) => assert!(window.quit()),
                WindowEvent::Ended => return,
                WindowEvent::Lost(why) => panic!("lost: {why}"),
                _ => {}
            }
        }
        told.recv_timeout(WAIT).expect("notified");
    }
}

#[test]
fn a_failed_start_says_why_and_one_given_up_is_ended() {
    let (tell, told) = mpsc::channel();
    let notify = move || {
        let _ = tell.send(());
    };
    let opening = super::scripted(|| Err("no machine".into()), notify).unwrap();
    told.recv_timeout(WAIT).unwrap();
    let failed = Box::new(opening).poll().map_err(drop).unwrap();
    assert_eq!(failed.map(drop).unwrap_err().to_string(), "no machine");

    let host = testkit::host(testkit::trunk(false));
    let fleet = Arc::clone(host.fleet());
    let project = OwnDir::for_test("window-given-up").unwrap();
    let own = project.clone();
    drop(super::scripted(|| Ok((host, own)), || {}).unwrap());
    let ended = || fleet.log.scope().is_cancelled().then_some(());
    ral_core::test_helper::eventually(WAIT, ended).expect("it is ended");
}

#[test]
fn what_waits_and_a_rewind_are_told_from_the_moment_they_are_sent() {
    let agent = testkit::trunk(false);
    let id = agent.id();
    let directory = crate::agent_directory::AgentDirectory::new(agent.fleet.log.clone());
    let provider_source = Arc::new(ProviderSource::scripted([]));
    let run_info = RunInfo::for_test(BTreeMap::new());
    let hub = Hub::new(
        directory,
        provider_source,
        run_info,
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    hub.host(|dial| {
        let mut window = Window::open(dial).unwrap();
        assert_eq!(born(&mut window), id);
        window.post(id, "go");
        assert_eq!(window.waiting(id), ["go"]);
        assert!(window.moving(id) && !window.rewinding(id));
        let _ = until(&mut window, |window, _| !window.moving(id));
        assert_eq!(window.waiting(id), ["go"]);
        window.command(id, AgentCommand::Rewind(1));
        assert!(window.moving(id) && window.rewinding(id));
        let _ = until(&mut window, |window, _| !window.moving(id));
        assert!(window.rewinding(id));
    });
}

#[test]
fn of_two_windows_only_the_one_that_asked_is_told_so() {
    let run = OwnDir::for_test("window-asked").unwrap();
    let script = Script::new()
        .then(Reply::text("one"))
        .then(Reply::text("two"));
    let config = LaunchConfig {
        folder_host: testkit::plain_folder_host().0,
        ..config(&run, Roles::default(), Vec::new())
    };
    let (host, _) = Host::start(
        config,
        "system".into(),
        LaunchEngine::for_test(scratch(&run)),
        scripted("test-model", script),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    let hub = hub(&host);
    hub.host(|dial| {
        let mut windows = [(); 2].map(|()| Window::open(dial).unwrap());
        let main = born(&mut windows[0]);
        assert_eq!(born(&mut windows[1]), main);
        // Of the lines at which each of `are` holds, in whichever order they come, whether each
        // window says that it asked.
        let asked = |windows: &mut [Window; 2], are: &[fn(&Record) -> bool]| {
            windows.each_mut().map(|window| {
                let mut said = vec![None; are.len()];
                until(window, |window, event| {
                    for commit in slices(std::slice::from_ref(event)) {
                        for (is, said) in are.iter().zip(&mut said) {
                            if commit.records().iter().any(|row| is(row.value())) {
                                *said = Some(window.asked(commit));
                            }
                        }
                    }
                    said.iter().all(Option::is_some)
                });
                said.into_iter().flatten().collect::<Vec<_>>()
            })
        };
        let answered = |row: &Record| matches!(row, Record::Control(Control::JobSettled { .. }));
        for text in ["first", "second"] {
            windows[0].post(main, text);
            let _ = asked(&mut windows, &[answered]);
        }
        let rewound = |row: &Record| matches!(row, Record::Transcript(Transcript::Rewound { .. }));
        let changed = |row: &Record| {
            matches!(row, Record::Control(Control::Briefed(brief)) if brief.outcome.is_some())
        };
        windows[0].command(main, AgentCommand::Rewind(2));
        let withdraw = FolderChange::Withdraw {
            folder: 0,
            survivors: Survivors::Stop,
        };
        windows[1].command(main, AgentCommand::Folder(withdraw));
        let both = asked(&mut windows, &[rewound, changed]);
        assert_eq!(both, [[true, false], [false, true]]);
        windows[1].command(main, AgentCommand::Rewind(1));
        assert_eq!(asked(&mut windows, &[rewound]), [[false], [true]]);
        windows[0].quit();
    });
}

#[test]
fn a_line_cut_short_is_the_end_of_the_stream() {
    let mut said = &b"{\"sync\":1}\n{\"quit\":{}}"[..];
    assert!(next_line(&mut said).unwrap().is_some());
    assert!(next_line(&mut said).unwrap().is_none());
}

/// A power cut may shorten the log that a window has read, and the exarchate be begun again.
#[test]
fn an_export_of_lines_that_the_log_has_lost_does_not_wait_for_them() {
    let host = testkit::host(testkit::trunk(false));
    let line = host.directory().reach().written.commit + 100;
    hub(&host).host(|dial| {
        let why = transcript(dial, AgentId::new(0), line, |_| Ok(())).unwrap_err();
        assert!(why.to_string().contains("lost its last lines"), "{why}");
    });
}
