//! A window whose link is cut, and which dials again.

use super::*;
use crate::agent_directory::UserAction;
use crate::record::{AgentCommand, JobId, Recorded, Token};
use crate::window::away::Redial;
use crate::window::messages::{FromWindow, NumberedAction};
use crate::window::socket::{Reading, SocketStream, UnixStream};
use crate::window::{Ends, Opening};
use ral_core::test_helper::eventually;
use std::collections::BTreeSet;
use std::io::{self, Read, Write as _};
use std::net::Shutdown;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

const WHOLE: [usize; 2] = [usize::MAX; 2];

/// A link to `hub` that is cut once it has carried `up` bytes to it or `down` to the window. What
/// it had not delivered by then it delivers once `late` has no sender.
pub(super) fn link(
    hub: &Arc<Hub>,
    [mut up, mut down]: [usize; 2],
    late: mpsc::Receiver<()>,
) -> io::Result<Ends> {
    let (from_window, mut to_exarchate) = io::pipe()?;
    let (mut from_exarchate, to_window) = io::pipe()?;
    let hub = Arc::clone(hub);
    thread::spawn(move || drop(hub.serve(from_window, to_window, false)));
    let (near, far) = UnixStream::pair()?;
    let (said, mut told) = (far.try_clone()?, far);
    thread::spawn(move || {
        let (mut buffer, mut held) = ([0; 512], Vec::new());
        while let Ok(read @ 1..) = Reading(&said).read(&mut buffer) {
            let passed = read.min(up);
            up -= passed;
            let _ = to_exarchate.write_all(&buffer[..passed]);
            held.extend_from_slice(&buffer[passed..read]);
            if !held.is_empty() {
                let _ = said.shutdown(Shutdown::Write);
            }
        }
        let _ = late.recv();
        let _ = to_exarchate.write_all(&held);
    });
    thread::spawn(move || {
        let mut buffer = [0; 512];
        while let Ok(read @ 1..) = from_exarchate.read(&mut buffer) {
            let passed = read.min(down);
            down -= passed;
            if told.write_all(&buffer[..passed]).is_err() || passed < read {
                break;
            }
        }
        let _ = told.shutdown(Shutdown::Write);
    });
    Ok(SocketStream::new(near, None).ends())
}

/// From now on `window` finds its exarchate by `dial`.
pub(super) fn heal(
    window: &mut Window,
    dial: impl Fn() -> io::Result<Ends> + Send + Sync + 'static,
) {
    window.heal(Some(Redial {
        place: "box".into(),
        dial: Arc::new(dial),
        notify: Arc::new(|| {}),
    }));
}

impl Window {
    /// Lose the link, for good.
    pub(crate) fn cut_off(&mut self) {
        heal(self, || Err(io::Error::other("no route")));
        self.lose(&io::Error::other("cut by hand"));
    }
}

/// A window whose first link carries `first`, and each later one everything; dropping what comes
/// with it delivers what the first held back.
fn cut_once(hub: &Arc<Hub>, first: [usize; 2]) -> (Window, mpsc::Sender<()>) {
    let (release, late) = mpsc::channel();
    let mut window = Window::on(link(hub, first, late).unwrap(), None).unwrap();
    let hub = Arc::clone(hub);
    heal(&mut window, move || link(&hub, WHOLE, mpsc::channel().1));
    (window, release)
}

fn length(word: &FromWindow) -> usize {
    let mut line = Vec::new();
    send(&mut line, word).unwrap();
    line.len()
}

fn hello() -> usize {
    length(&FromWindow::Hello {
        shape: SHAPE,
        window: Token::mint().unwrap(),
        past: None,
    })
}

/// The prompts of the log, and how often each is there.
fn posts(dir: &OwnDir) -> BTreeMap<String, usize> {
    let mut posts = BTreeMap::new();
    for commit in folded(dir).1 {
        for row in commit.records() {
            if let Record::Control(Control::Posted(post)) = row.value() {
                *posts.entry(post.text.clone()).or_default() += 1;
            }
        }
    }
    posts
}

/// The words that an event gives back.
fn returned(event: &WindowEvent) -> Vec<String> {
    match event {
        WindowEvent::Back { messages, .. } => messages.iter().map(ToString::to_string).collect(),
        WindowEvent::Declined { back, .. } => back.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn a_message_cut_after_any_byte_is_in_the_log_or_back_and_never_taken_late() {
    let host = testkit::host(testkit::trunk(false));
    let (hub, dir) = (hub(&host), host.dir().clone());
    let text = |cut: usize| format!("cut after {cut:03}");
    let whole = length(&FromWindow::NumberedAction(NumberedAction {
        number: 1,
        agent: AgentId::new(0),
        action: UserAction::Post(text(0).into()),
    }));
    for cut in 0..=whole {
        let (mut window, release) = cut_once(&hub, [hello() + cut, usize::MAX]);
        let main = born(&mut window);
        window.post(main, text(cut));
        // What is untaken is told after the lines that were read with it.
        let heard = until(&mut window, |window, event| {
            let told = matches!(event, WindowEvent::Declined { .. });
            !window.moving(main) && (told || cut == whole)
        });
        let back: Vec<_> = heard.iter().flat_map(returned).collect();
        if cut == whole {
            assert!(back.is_empty(), "{back:?}");
            assert_eq!(posts(&dir).get(&text(cut)), Some(&1));
            continue;
        }
        assert_eq!(back, [text(cut)]);
        // The old connection delivers the rest, and the new one is heard after it.
        drop(release);
        thread::sleep(Duration::from_millis(5));
        window.post(main, format!("since {cut:03}"));
        let _ = until(&mut window, |window, _| !window.moving(main));
        let posts = posts(&dir);
        assert_eq!(posts.get(&text(cut)), None);
        assert_eq!(posts.get(&format!("since {cut:03}")), Some(&1));
    }
}

#[test]
fn what_was_lost_together_comes_back_in_its_order_and_a_command_is_named() {
    let host = testkit::host(testkit::trunk(false));
    let (mut window, _late) = cut_once(&hub(&host), [hello(), usize::MAX]);
    let main = born(&mut window);
    window.post(main, "one");
    window.command(main, AgentCommand::Context);
    window.post(main, "two");
    // By now nothing can be written, which the window has not heard yet.
    thread::sleep(Duration::from_millis(50));
    window.recall(main);
    let heard = until(&mut window, |window, event| {
        matches!(event, WindowEvent::Link) && window.lost_link().is_none()
    });
    let whys: Vec<_> = (heard.iter())
        .filter_map(|event| match event {
            WindowEvent::Declined { why, .. } => Some(why.as_str()),
            _ => None,
        })
        .collect();
    // Each is put before what the box holds.
    let back: Vec<_> = heard.iter().flat_map(returned).collect();
    assert_eq!(back, ["two", "one"]);
    let named = [&whys[0], &whys[2]].map(|why| why.rsplit_once("not have this: "));
    let named = named.map(|parts| parts.expect("it is named").1);
    assert_eq!(named, ["taking queued prompts back", "/context"]);
}

/// Numbers that look random and are the same each time.
struct Dice(AtomicU64);

impl Dice {
    fn below(&self, limit: usize) -> usize {
        let step = |x: u64| {
            let x = x ^ (x << 13);
            let x = x ^ (x >> 7);
            Some(x ^ (x << 17))
        };
        let last = (self.0).try_update(Ordering::SeqCst, Ordering::SeqCst, step);
        usize::try_from(last.unwrap() >> 16).unwrap() % limit
    }
}

/// Everything at once: a window acts while its link is cut again and again after any byte, either
/// way, and what the old ones held arrives at any time.
#[test]
fn nothing_is_lost_or_done_twice_over_a_link_that_is_cut_again_and_again() {
    const ACTS: usize = 150;
    let dir = OwnDir::for_test("window-cut").unwrap();
    let slowly =
        |text: &str| Reply::text(text).meanwhile(|| thread::sleep(Duration::from_millis(3)));
    let script = (0..ACTS).fold(Script::new(), |script, _| script.then(slowly("answered")));
    let host = start(
        &dir,
        script,
        vec![Script::new().then(slowly("the last answer"))],
    );
    let hub = hub(&host);
    let dice = Arc::new(Dice(AtomicU64::new(0x9E37_79B9_7F4A_7C15)));
    let late = Arc::new(Mutex::new(Vec::new()));
    let steady = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let mut window = Window::on(link(&hub, WHOLE, mpsc::channel().1).unwrap(), None).unwrap();
    let main = born(&mut window);
    let side = open_session(&mut window, main, "side");
    let dials = AtomicU64::new(0);
    heal(&mut window, {
        let (hub, dice, late, steady) = (
            Arc::clone(&hub),
            Arc::clone(&dice),
            Arc::clone(&late),
            Arc::clone(&steady),
        );
        move || {
            let (release, held) = mpsc::channel();
            late.lock_ignore_poison().push(release);
            // A third in vain makes the window wait for long.
            let carries = match dials.fetch_add(1, Ordering::SeqCst) % 3 {
                _ if steady.load(Ordering::SeqCst) => WHOLE,
                2 => [600 + dice.below(1200), 1 << 20],
                _ => [dice.below(1200), dice.below(6000)],
            };
            link(&hub, carries, held)
        }
    });

    let mut heard = Vec::new();
    let hear = |window: &mut Window, heard: &mut Vec<WindowEvent>, limit| {
        while let Some(event) = window.within(limit) {
            assert!(!matches!(&event, WindowEvent::Ended | WindowEvent::Lost(_)));
            heard.push(event);
        }
    };
    let mut words = Vec::new();
    // The first link is cut by hand, once each session has something to do.
    window.post(side, "to the side");
    for act in 0..ACTS {
        match dice.below(12) {
            0 => window.recall(main),
            1 => window.stop(main),
            2 => window.command(main, AgentCommand::Context),
            3 if act > ACTS / 2 => drop(
                host.fleet()
                    .exarchate
                    .address(side)
                    .map(|side| side.close_for_test()),
            ),
            to => {
                words.push(format!("<{act}>"));
                let agent = if to == 4 { side } else { main };
                window.post(agent, format!("<{act}>"));
            }
        }
        if act == 5 {
            window.lose(&io::Error::other("cut by hand"));
        }
        hear(
            &mut window,
            &mut heard,
            Duration::from_micros(dice.below(3000) as u64),
        );
        let held = late.lock_ignore_poison().len();
        if held > 0 && dice.below(3) == 0 {
            drop(late.lock_ignore_poison().swap_remove(dice.below(held)));
        }
    }
    steady.store(true, Ordering::SeqCst);
    late.lock_ignore_poison().clear();
    let settled = |window: &Window| {
        window.lost_link().is_none()
            && window.unsettled().is_empty()
            && window.log().is_quiesced(main)
            && window.log().written() == host.directory().cursors().written
    };
    let quiesced = eventually(WAIT, || {
        late.lock_ignore_poison().clear();
        hear(&mut window, &mut heard, Duration::from_millis(20));
        settled(&window).then_some(())
    });
    assert!(quiesced.is_some(), "{:?}", window.unsettled());

    let (log, commits) = folded(&dir);
    let mut numbers = BTreeSet::new();
    let mut taken = String::new();
    for row in commits
        .iter()
        .flat_map(Commit::records)
        .map(Recorded::value)
    {
        match row {
            Record::Control(Control::Asked { action, .. }) => {
                assert!(numbers.insert(*action), "act {action} was done twice");
            }
            Record::Transcript(Transcript::UserPrompt { text, .. }) => taken.push_str(text),
            _ => {}
        }
    }
    let posts = posts(&dir);
    let back = heard.iter().flat_map(returned).collect::<String>();
    let queued = window.log().queued(main).concat() + &window.log().queued(side).concat();
    let mut fates = [0; 3];
    for word in words {
        let logged = posts.get(&word).copied().unwrap_or_default();
        let count = |text: &str| text.matches(&word).count();
        let fate = [&back, &taken, &queued].map(|text| count(text));
        assert_eq!(fate.iter().sum::<usize>(), 1, "{word}: {fate:?}");
        assert!(
            logged <= 1 && (logged == 1 || fate[0] == 1),
            "{word}: {logged}"
        );
        for (sum, one) in fates.iter_mut().zip(fate) {
            *sum += one;
        }
    }
    assert!(
        fates[0] > 0 && fates[1] > 0,
        "the dice are loaded: {fates:?}"
    );

    assert_eq!(window.log().written(), log.written());
    assert_eq!(window.log().usage().output, log.usage().output);
    for agent in [main, side] {
        assert_eq!(window.log().queued(agent), log.queued(agent));
    }
    let mine: Vec<_> = slices(&heard)
        .filter(|slice| slice.agent() == main)
        .map(Commit::number)
        .collect();
    let first = mine[0];
    let all = commits
        .iter()
        .filter(|slice| slice.agent() == main && slice.number() >= first);
    assert_eq!(mine, all.map(Commit::number).collect::<Vec<_>>());
}

/// What a thread holds while it reads or dials.
struct Held<T>(T, #[allow(dead_code, reason = "counted")] Arc<()>);

impl<T: Read> Read for Held<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

#[test]
fn a_window_that_is_dropped_ends_its_thread_wherever_that_is() {
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    // Three in vain, so that it waits for long; to one who never greets; and to the exarchate.
    for (dialled, met) in [(3, None), (1, Some(false)), (1, Some(true))] {
        let mut window = cut_once(&hub, WHOLE).0;
        let _ = born(&mut window);
        let (held, dials) = (Arc::new(()), Arc::new(AtomicU64::new(0)));
        let (counted, hub) = (Arc::clone(&dials), Arc::clone(&hub));
        let token = Arc::clone(&held);
        heal(&mut window, move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let (input, out) = match met {
                None => return Err(io::Error::other("no route")),
                Some(true) => link(&hub, WHOLE, mpsc::channel().1)?,
                Some(false) => {
                    let (near, far) = UnixStream::pair()?;
                    let mut far = SocketStream::new(far, None);
                    // It leaves when the window does, as a relay and an exarchate do.
                    thread::spawn(move || io::copy(&mut far, &mut io::sink()));
                    SocketStream::new(near, None).ends()
                }
            };
            Ok((Box::new(Held(input, Arc::clone(&token))), out))
        });
        window.lose(&io::Error::other("cut by hand"));
        // The loss itself, and each dial in vain or the return.
        let mut links = if met == Some(false) { 1 } else { dialled + 1 };
        eventually(WAIT, || {
            while links > 0
                && let Some(event) = window.within(Duration::ZERO)
            {
                links -= u64::from(matches!(event, WindowEvent::Link));
            }
            (links == 0 && dials.load(Ordering::SeqCst) == dialled).then_some(())
        })
        .expect("it has dialled");
        drop(window);
        eventually(WAIT, || (Arc::strong_count(&held) == 1).then_some(()))
            .unwrap_or_else(|| panic!("the thread lives on: {met:?}"));
        assert_eq!(dials.load(Ordering::SeqCst), dialled);
    }
}

#[test]
fn without_a_link_nothing_is_sent_and_each_act_is_told_so() {
    let host = testkit::host(testkit::trunk(false));
    let mut window = cut_once(&hub(&host), WHOLE).0;
    let main = born(&mut window);
    heal(&mut window, || {
        Err(io::Error::other("ssh: no route to host"))
    });
    window.lose(&io::Error::other("nothing came"));
    let lost = |window: &Window| window.lost_link().map_or_default(ToString::to_string);
    assert!(
        lost(&window).ends_with(", trying again: nothing came"),
        "{}",
        lost(&window)
    );
    let _ = until(&mut window, |window, _| {
        lost(window).ends_with("ssh: no route to host")
    });
    assert!(lost(&window).starts_with("no link to box since "));
    while window.within(Duration::from_millis(100)).is_some() {}
    for action in [
        UserAction::Post("words".into()),
        UserAction::Stop(Some(JobId::from(1))),
        UserAction::Recall,
        UserAction::Command(AgentCommand::Clear),
    ] {
        let words = matches!(action, UserAction::Post(_));
        window.send(main, action);
        let Some(WindowEvent::Declined { why, back, .. }) = window.within(Duration::ZERO) else {
            panic!("it is not answered");
        };
        assert_eq!(why, "not sent: there is no link");
        assert_eq!(back.is_some(), words);
    }
    assert!(!window.quit() && window.unsettled().is_empty());
}

#[test]
fn what_a_recall_without_an_answer_may_have_taken_is_in_doubt_whoever_sent_it() {
    let host = testkit::host(testkit::trunk(false));
    hub(&host).host(|dial| {
        let [mut before, mut window] = [(); 2].map(|()| Window::open(dial).unwrap());
        let main = born(&mut window);
        before.post(main, "sent before");
        let _ = until(&mut window, |window, _| {
            window.log().recallable(main) == ["sent before"]
        });
        window.recall(main);
        window.cut_off();
        let (unborne, unsure, others) = window.into_unlogged(main);
        assert_eq!((unborne, unsure), (vec![], vec!["sent before".into()]));
        assert_eq!(others, ["taking queued prompts back"]);
    });
}

#[test]
fn an_opening_heals_before_all_of_the_log_is_read_and_tells_of_a_dial_that_failed() {
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    let ends = link(&hub, WHOLE, mpsc::channel().1).unwrap();
    let mut opening = Opening::on(ends, None, || {}).unwrap();
    let (tell, told) = mpsc::channel();
    let dialled = AtomicU64::new(0);
    opening.redial = Some(Redial {
        place: "box".into(),
        dial: Arc::new(move || match dialled.fetch_add(1, Ordering::SeqCst) {
            0 => Err(io::Error::other("no route")),
            _ => link(&hub, WHOLE, mpsc::channel().1),
        }),
        notify: Arc::new(move || {
            let _ = tell.send(());
        }),
    });
    let mut window = opening.within(WAIT).unwrap();
    assert!(!window.caught_up());
    window.lose(&io::Error::other("cut by hand"));
    // As an app, it looks only when it is told to.
    while window.lost_link().is_some() {
        while window.within(Duration::ZERO).is_some() {}
        if window.lost_link().is_some() {
            told.recv_timeout(WAIT).expect("told that there is more");
        }
    }
}

#[test]
fn a_window_that_comes_back_to_another_life_ends() {
    let [one, two] = [(); 2].map(|()| testkit::host(testkit::trunk(false)));
    let mut window = cut_once(&hub(&one), WHOLE).0;
    let _ = born(&mut window);
    let another = hub(&two);
    heal(&mut window, move || {
        link(&another, WHOLE, mpsc::channel().1)
    });
    window.lose(&io::Error::other("cut by hand"));
    let end = until(&mut window, |_, event| {
        matches!(event, WindowEvent::Lost(_))
    })
    .pop();
    let Some(WindowEvent::Lost(why)) = end else {
        unreachable!("`until` stops there");
    };
    assert!(why.contains("was begun again"), "{why}");
}

#[test]
fn who_ends_while_the_link_is_lost_is_heard_to_the_last_line() {
    let host = testkit::host(testkit::trunk(false));
    let hub = hub(&host);
    let [mut window, mut other] = [(); 2].map(|()| cut_once(&hub, WHOLE).0);
    let main = born(&mut window);
    assert_eq!(born(&mut other), main);
    let side = open_session(&mut other, main, "side");
    assert_eq!(born(&mut window), side);
    window.lose(&io::Error::other("cut by hand"));
    host.fleet()
        .exarchate
        .address(side)
        .unwrap()
        .close_for_test();
    let gone = |_: &Window, event: &WindowEvent| matches!(event, WindowEvent::Gone(who, _) if *who == side);
    let _ = until(&mut other, gone);
    let heard = until(&mut window, gone);
    let closes = |row: &Record| matches!(row, Record::Control(Control::SessionClosed));
    let mut rows = slices(&heard).flat_map(Commit::records);
    assert!(
        rows.any(|row| closes(row.value())),
        "its end came before its last line"
    );
}

#[test]
fn a_certification_asked_over_a_lost_link_is_asked_again() {
    let mut agent = testkit::trunk(false);
    let exarchate = Arc::clone(&agent.fleet.exarchate);
    let hub = Hub::new(
        crate::agent_directory::AgentDirectory::new(Arc::clone(&exarchate)),
        Arc::new(ProviderSource::scripted([])),
        ExarchateInfo::for_test(BTreeMap::new()),
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    let (mut window, _late) = cut_once(&hub, [hello(), usize::MAX]);
    let _ = born(&mut window);
    let log = &mut agent.body.log;
    log.append_user("go".into(), Voice::Human).unwrap();
    let line = exarchate.written().unwrap().commit;
    let _ = until(&mut window, |window, _| {
        window.log().written().commit == line
    });
    assert!(!window.certified(line));
    window.sync(line);
    let _ = until(&mut window, |window, _| window.certified(line));
}

#[test]
fn a_trouble_is_told_once_though_the_link_was_cut() {
    let host = testkit::host(testkit::trunk(false));
    let (hub, live) = (hub(&host), host.directory());
    let mut first = cut_once(&hub, WHOLE).0;
    // It counts as having been there once it is told of the agent.
    let _ = born(&mut first);
    live.live().trouble("before its time".into());
    let mut window = cut_once(&hub, WHOLE).0;
    let trouble = |event: &WindowEvent| match event {
        WindowEvent::Trouble(why) => Some(why.clone()),
        _ => None,
    };
    live.live().trouble("one".into());
    let mut heard = until(&mut window, |_, event| trouble(event).is_some());
    window.lose(&io::Error::other("cut by hand"));
    live.live().trouble("two".into());
    heard.extend(until(&mut window, |_, event| trouble(event).is_some()));
    assert_eq!(
        heard.iter().filter_map(trouble).collect::<Vec<_>>(),
        ["one", "two"]
    );
}
