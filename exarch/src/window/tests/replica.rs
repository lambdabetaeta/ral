//! A window that keeps the log it is sent.

use super::rejoin::{heal, link};
use super::*;
use crate::agent_directory::AgentDirectory;
use crate::window::messages::LOG_LINE;
use crate::window::window_log::WindowLog;
use crate::window::{Ends, Replica};
use ral_core::path::Visibility;
use std::io::{self, Read};
use std::sync::Mutex;

/// What a window is told, kept as it is read.
struct Tapped(Box<dyn Read + Send>, Arc<Mutex<Vec<u8>>>);

impl Read for Tapped {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(buffer)?;
        self.1
            .lock_ignore_poison()
            .extend_from_slice(&buffer[..read]);
        Ok(read)
    }
}

/// Open a window that keeps `name`'s log in `folder`, over a link that carries it `down` bytes, and
/// hear it until it has caught up or the link is lost. Returns the window, the numbers of the lines
/// that it showed, and how many bytes of the log it was sent.
fn open(hub: &Arc<Hub>, folder: &OwnDir, down: usize) -> Option<(Window, Vec<u64>, usize)> {
    let told = Arc::new(Mutex::new(Vec::new()));
    let (input, out) = link(hub, [usize::MAX, down], mpsc::channel().1).unwrap();
    let ends: Ends = (Box::new(Tapped(input, Arc::clone(&told))), out);
    let replica = Replica::open(folder, NAME).expect("nobody holds it");
    let mut window = Window::on(ends, Some(replica)).ok()?;
    let mut shown = Vec::new();
    while !window.caught_up() {
        match next(&mut window) {
            WindowEvent::Slice(commit) => shown.push(commit.number()),
            WindowEvent::Lost(_) => break,
            _ => {}
        }
    }
    let sent = (told.lock_ignore_poison())
        .split_inclusive(|&byte| byte == b'\n')
        .filter(|line| line.starts_with(LOG_LINE))
        .map(<[u8]>::len)
        .sum();
    Some((window, shown, sent))
}

const NAME: &str = "2026-12-24-101502-4711";
const FILE: &str = "2026-12-24-101502-4711.jsonl";

/// A hub, and what makes its log longer and gives all of it.
fn hub() -> (Arc<Hub>, impl FnMut(&str) -> Vec<u8>) {
    let mut agent = testkit::trunk(false);
    let exarchate = Arc::clone(&agent.fleet.exarchate);
    let directory = AgentDirectory::new(Arc::clone(&exarchate));
    let hub = Hub::new(
        directory.clone(),
        Arc::new(ProviderSource::scripted([])),
        ExarchateInfo::for_test(BTreeMap::new()),
        Arc::new(|_| crate::account_store::StoreErrors::new()),
    );
    let say = move |words: &str| {
        let log = &mut agent.body.log;
        log.append_user(words.into(), Voice::Human).unwrap();
        let answer = ChatMessage::assistant(words);
        log.append_assistant(answer, None, None).unwrap();
        directory
            .certify(exarchate.written().unwrap().commit)
            .unwrap();
        let mut bytes = Vec::new();
        exarchate.record().unwrap().read_to_end(&mut bytes).unwrap();
        bytes
    };
    (hub, say)
}

#[test]
fn a_replica_however_it_was_left_gives_the_exarchates_fold_and_only_the_new_is_sent() {
    let (hub, mut say) = hub();
    let folder = OwnDir::for_test("window-replica").unwrap();
    let kept = || folder.read(FILE).unwrap();
    // Open on a replica that holds `file`, and see that nothing but what is new was sent.
    let reopen = |log: &[u8], file: &[u8]| {
        folder.replace(FILE, file, Visibility::Private).unwrap();
        let (window, shown, sent) = open(&hub, &folder, usize::MAX).expect("greeted");
        let mut fold = WindowLog::new();
        let lines = log.split_inclusive(|&byte| byte == b'\n');
        let numbers: Vec<_> = lines
            .flat_map(|line| fold.read(line, |_, _| {}).unwrap())
            .map(|commit| commit.number())
            .collect();
        assert_eq!(window.log().written(), fold.written());
        assert_eq!(shown, numbers);
        let whole = log.starts_with(file) && file.last().is_none_or(|&byte| byte == b'\n');
        let had = if whole { file.len() } else { 0 };
        assert_eq!(
            sent,
            log.len() - had,
            "of a replica of {} bytes",
            file.len()
        );
        // Windows lets nobody else read what is locked.
        drop(window);
        assert_eq!(kept(), log);
    };

    let log = say("one");
    let held = Replica::open(&folder, NAME).unwrap();
    assert!(Replica::open(&folder, NAME).is_err(), "it has one writer");
    drop(held);
    // The window goes after some byte that it was sent, until that is after the last.
    for down in (0..).step_by(41) {
        folder.replace(FILE, b"", Visibility::Private).unwrap();
        let all = open(&hub, &folder, down).is_some_and(|(.., sent)| sent == log.len());
        reopen(&log, &kept());
        if all {
            break;
        }
    }
    // Cut or changed by each line's end, and here and there.
    let ends = log.iter().enumerate().filter(|&(_, &byte)| byte == b'\n');
    let by_an_end = ends.flat_map(|(at, _)| [at.saturating_sub(1), at, at + 1]);
    let at: BTreeSet<_> = by_an_end.chain((0..log.len()).step_by(41)).collect();
    for at in at.into_iter().filter(|&at| at < log.len()) {
        reopen(&log, &log[..at]);
        let mut changed = log.clone();
        changed[at] ^= 1;
        reopen(&log, &changed);
    }
    let lost = [&log[..], b"more\n"].concat();
    reopen(&log, &lost);
    let longer = say("two");
    reopen(&longer, &log);
    // The log lost its last lines, and has others in their place.
    reopen(&longer, &lost);
}

#[test]
fn a_replica_goes_on_over_a_new_link() {
    let (hub, mut say) = hub();
    let folder = OwnDir::for_test("window-replica-link").unwrap();
    let (mut window, ..) = open(&hub, &folder, usize::MAX).unwrap();
    heal(&mut window, move || {
        link(&hub, [usize::MAX; 2], mpsc::channel().1)
    });
    let mut shown = Vec::new();
    let mut log = Vec::new();
    for words in ["one", "two"] {
        window.lose(&io::Error::other("cut by hand"));
        log = say(words);
        while window.log().written().end < log.len() as u64 || window.lost_link().is_some() {
            if let WindowEvent::Slice(commit) = next(&mut window) {
                shown.push(commit.number());
            }
        }
    }
    assert!(shown.is_sorted_by(|a, b| a + 1 == *b), "{shown:?}");
    drop(window);
    assert_eq!(folder.read(FILE).unwrap(), log);
}

/// On Windows nobody can cut a file that another has locked.
#[cfg(unix)]
#[test]
fn a_replica_that_cannot_be_read_whole_is_emptied_and_costs_one_window() {
    let (hub, mut say) = hub();
    let log = say("one");
    let folder = OwnDir::for_test("window-replica-lost").unwrap();
    for left in (0..log.len()).step_by(97) {
        folder.replace(FILE, &log, Visibility::Private).unwrap();
        let replica = Replica::open(&folder, NAME).unwrap();
        let ends = link(&hub, [usize::MAX; 2], mpsc::channel().1).unwrap();
        let mut window = Window::on(ends, Some(replica)).unwrap();
        let file = folder.open_update(FILE).unwrap();
        file.set_len(left as u64).unwrap();
        let why = loop {
            if let WindowEvent::Lost(why) = next(&mut window) {
                break why;
            }
        };
        assert!(why.contains("copy of the log"), "{why}");
        assert!(window.log().written().end <= left as u64);
        drop(window);
        assert_eq!(folder.read(FILE).unwrap(), b"");
    }
}

#[test]
fn a_replica_is_its_users_alone_and_goes_after_thirty_days_unless_a_window_holds_it() {
    let folder = OwnDir::for_test("window-replica-old").unwrap();
    let names = ["2026-12-24-101502-1", "2026-12-24-101502-2", NAME];
    let [old, held, new] = names.map(|name| format!("{name}.jsonl"));
    let _held = Replica::open(&folder, names[1]).unwrap();
    let month = Duration::from_hours(30 * 24 + 1);
    for name in [&*old, &held, "saved.jsonl"] {
        let file = folder.append(name).unwrap();
        file.set_modified(std::time::SystemTime::now() - month)
            .unwrap();
    }
    let _new = Replica::open(&folder, NAME).unwrap();
    let left: BTreeSet<_> = (folder.list().unwrap().into_iter())
        .map(|entry| entry.name)
        .collect();
    assert_eq!(left, BTreeSet::from([held, new, "saved.jsonl".into()]));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(folder.path().join(FILE)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    }
}
