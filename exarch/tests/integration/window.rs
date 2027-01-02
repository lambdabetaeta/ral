//! `exarch --detach`, `attach` and `list` as they are used: an exarchate on a machine behind an
//! `sshd`, or here, and windows on it, each on a terminal of its own. The model is a script.

use crate::model::{Model, declare, keep_endpoint, soon};
use crate::place::{EXARCH, Ssh, log_in, rows, running};
use crate::scripted_home::{FAKE, ScriptedHome};
use crate::starting::Home;
use ral_core::test_helper::{eventually, heeding_signals};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process, setsid};
use rustix::{fs, process, pty, termios};
use serde_json::Value;
use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tempfile::TempDir;

const HOLD: &str = "echo now > begun; sleep 6543";

/// The two machines, as two homes, and the exarchates begun on the far one.
struct Machines {
    ssh: Ssh,
    lap: TempDir,
    model: Model,
    begun: RefCell<Vec<String>>,
}

/// The process of `name`, which its name ends in.
fn process_of(name: &str) -> Option<Pid> {
    Pid::from_raw(name.rsplit('-').next()?.parse().ok()?)
}

fn end(names: &[String]) {
    let serving = running(&[EXARCH, "--serve"]);
    for pid in names.iter().filter_map(|name| process_of(name)) {
        if serving.contains(&pid) {
            let _ = kill_process(pid, Signal::KILL);
        }
    }
}

impl Drop for Machines {
    fn drop(&mut self) {
        end(&self.begun.borrow());
    }
}

/// An environment of `home`'s alone.
pub(crate) fn at_home(command: &mut Command, home: &Path) {
    heeding_signals(command)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color")
        .env("FAKE_API_KEY", "a-key");
}

pub(crate) fn said(done: Output) -> String {
    let said = String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned();
    assert!(done.status.success(), "{said}");
    said
}

/// The name in what `--detach` printed.
fn begun(said: &str) -> String {
    let line = said.lines().next().unwrap_or_default();
    line.rsplit(' ').next().unwrap().to_owned()
}

impl Machines {
    fn new(answers: impl Fn(&str, usize) -> String + Send + 'static) -> Option<Self> {
        let ssh = Ssh::new()?;
        let model = Model::new(answers);
        let lap = tempfile::tempdir().unwrap();
        declare(&ssh.home(), &["none".into()], "/", &model);
        declare(lap.path(), &ssh.argv(&[EXARCH]), "/", &model);
        Some(Self {
            ssh,
            lap,
            model,
            begun: RefCell::default(),
        })
    }

    /// Begin an exarchate over an ssh that then ends, and return its name.
    fn start(&self, flags: &str) -> String {
        let begin = format!(
            "cd ~/work && {EXARCH} --detach --provider fake --model scripted --base dangerous {flags}"
        );
        let argv = self.ssh.argv(&[&begin]);
        let mut start = Command::new(&argv[0]);
        start.args(&argv[1..]).stdin(Stdio::null());
        at_home(&mut start, self.lap.path());
        let said = said(start.output().unwrap());
        assert!(said.starts_with("work "), "{said}");
        let name = begun(&said);
        self.begun.borrow_mut().push(name.clone());
        name
    }

    fn exarch(&self, words: &[&str]) -> Command {
        let mut exarch = Command::new(EXARCH);
        exarch.args(words).current_dir(self.lap.path());
        at_home(&mut exarch, self.lap.path());
        exarch
    }

    fn living(&self) -> String {
        said(self.exarch(&["list", "--at", "there"]).output().unwrap())
    }

    fn attach(&self, words: &[&str]) -> Pane {
        Pane::open(&mut self.exarch(&[&["attach", "--at", "there"], words].concat()))
    }

    fn work(&self) -> PathBuf {
        self.ssh.home().join("work")
    }

    fn record(&self) -> Vec<Value> {
        let line = |line| serde_json::from_str::<Value>(line).unwrap()["commit"]["line"].take();
        // The last may be half written.
        let log = log_in(&self.ssh.home());
        log.split_inclusive('\n')
            .filter(|text| text.ends_with('\n'))
            .map(line)
            .collect()
    }

    /// How often `text` was posted.
    fn posts(&self, text: &str) -> usize {
        (self.record().iter())
            .flat_map(|line| rows(line, "posted"))
            .filter(|post| post["text"] == text)
            .count()
    }

    /// Wait until the log has a decision of `kind`.
    fn decided(&self, kind: &str) {
        soon(kind, || {
            let record = self.record();
            let made = record
                .iter()
                .any(|line| line["decision"].get(kind).is_some());
            made.then_some(())
        });
    }

    fn posted(&self, text: &str, times: usize) {
        soon(text, || (self.posts(text) == times).then_some(()));
    }
}

/// The Esc key in a form with an end: a bare one is told from the start of a longer key by time.
pub(crate) const ESC: &str = "\x1b[27u";

/// A window on a terminal of its own.
pub(crate) struct Pane {
    pub(crate) child: Child,
    /// The terminal, which closes when this goes.
    pub(crate) keys: Option<Arc<File>>,
    shown: Arc<Mutex<Vec<u8>>>,
    /// Ends once no process has the terminal open.
    reader: JoinHandle<()>,
}

impl Pane {
    pub(crate) fn open(window: &mut Command) -> Self {
        let flags = pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY | pty::OpenptFlags::CLOEXEC;
        let master = pty::openpt(flags).unwrap();
        pty::grantpt(&master).unwrap();
        pty::unlockpt(&master).unwrap();
        let name = pty::ptsname(&master, Vec::new()).unwrap();
        let flags = fs::OFlags::RDWR | fs::OFlags::NOCTTY | fs::OFlags::CLOEXEC;
        let slave = File::from(fs::open(name, flags, fs::Mode::empty()).unwrap());
        let size = termios::Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        termios::tcsetwinsize(&slave, size).unwrap();
        window
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: both calls are async-signal-safe.
        unsafe {
            window.pre_exec(|| {
                setsid()?;
                Ok(process::ioctl_tiocsctty(rustix::stdio::stdin())?)
            });
        }
        let child = window.spawn().unwrap();
        // The parent's ends of the terminal, which would keep it open.
        window
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let master = Arc::new(File::from(master));
        let shown = Arc::<Mutex<Vec<u8>>>::default();
        let terminal = Arc::downgrade(&master);
        let kept = Arc::clone(&shown);
        let reader = std::thread::spawn(move || {
            let mut buffer = vec![0; 1 << 16];
            while let Some(terminal) = terminal.upgrade() {
                let mut asked = [PollFd::new(&*terminal, PollFlags::IN)];
                let tick = Timespec {
                    tv_sec: 0,
                    tv_nsec: 50_000_000,
                };
                if poll(&mut asked, Some(&tick)).unwrap() == 0 {
                    continue;
                }
                let Ok(n @ 1..) = (&*terminal).read(&mut buffer) else {
                    break;
                };
                // A window that asks what the terminal can do would wait for this.
                if buffer[..n].windows(3).any(|asked| asked == b"\x1b[c") {
                    let _ = (&*terminal).write_all(b"\x1b[?62c");
                }
                kept.lock().unwrap().extend_from_slice(&buffer[..n]);
            }
        });
        Self {
            child,
            keys: Some(master),
            shown,
            reader,
        }
    }

    pub(crate) fn pid(&self) -> Pid {
        Pid::from_child(&self.child)
    }

    pub(crate) fn screen(&self) -> String {
        self.drawn(0)
    }

    /// What was drawn after the first `before` bytes.
    fn drawn(&self, before: usize) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()[before..]).into_owned()
    }

    /// Wait until `word` has been drawn.
    pub(crate) fn shows(&self, word: &str) {
        soon(word, || self.screen().contains(word).then_some(()));
    }

    pub(crate) fn press(&self, keys: &str) {
        let mut terminal = &**self.keys.as_ref().unwrap();
        terminal.write_all(keys.as_bytes()).unwrap();
    }

    /// Enter `line` as a bracketed paste, whose end tells the Enter after it from its text however
    /// late both are read.
    pub(crate) fn enter(&self, line: &str) {
        self.press(&format!("\x1b[200~{line}\x1b[201~\r"));
    }

    /// Press `keys`, and wait until `word`, which the screen may have had before, is drawn anew.
    pub(crate) fn press_for(&self, keys: &str, word: &str) {
        let before = self.shown.lock().unwrap().len();
        self.press(keys);
        soon(word, || self.drawn(before).contains(word).then_some(()));
    }

    /// The end of the window: whether it went well, and all that it has shown.
    pub(crate) fn ended(&mut self) -> (bool, String) {
        let status = soon("end of the window", || self.child.try_wait().unwrap());
        // Its last words may still be on their way, and a process that it left may have the
        // terminal.
        let read = || self.reader.is_finished().then_some(());
        let _ = eventually(Duration::from_millis(200), read);
        (status.success(), self.screen())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Kill the one child of `window`.
fn lose_link(window: &Pane) {
    let child = Command::new("pgrep")
        .args(["-P", &window.pid().as_raw_nonzero().to_string()])
        .output();
    let child = String::from_utf8(child.unwrap().stdout).unwrap();
    let link = Pid::from_raw(child.trim().parse().unwrap());
    kill_process(link.unwrap(), Signal::KILL).unwrap();
}

#[test]
fn an_exarchate_begun_over_ssh_is_worked_and_ended_from_windows_elsewhere() {
    let held = |last: &str, _| {
        if last.contains("begin") {
            HOLD
        } else {
            "SAY heard"
        }
        .into()
    };
    let Some(there) = Machines::new(held) else {
        return;
    };
    let name = there.start("");
    let listed = there.living();
    for word in [&*name, "/home/work", "scripted", "ready"] {
        assert!(listed.contains(word), "{word}: {listed}");
    }

    let mut one = there.attach(&[]);
    one.shows("scripted");
    one.enter("begin");
    soon("command", || {
        there.work().join("begun").exists().then_some(())
    });
    assert!(there.living().contains("evaluating for"));
    one.enter("marmalade");
    there.posted("marmalade", 1);

    // Both stop it; the queued words go to one of them.
    let mut two = there.attach(&["work"]);
    two.shows("marmalade");
    one.press(ESC);
    two.press(ESC);
    let withdrawn = || {
        let record = there.record();
        record
            .iter()
            .map(|line| rows(line, "withdrawn").len())
            .sum()
    };
    soon("Stop", || (withdrawn() == 1).then_some(()));
    let left = || running(&["sleep", "6543"]).is_empty().then_some(());
    soon("end of the command", left);
    // Enter does nothing in the box that the words did not come back to, nor before they do.
    soon("the words again", || {
        one.press("\r");
        two.press("\r");
        (there.posts("marmalade") == 2).then_some(())
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((there.posts("marmalade"), withdrawn()), (2, 1));

    two.enter("/model");
    two.shows("second");
    two.press("\x1b[B");
    two.press("\r");
    soon("switch", || {
        log_in(&there.ssh.home())
            .contains(r#""model":"second""#)
            .then_some(())
    });
    two.enter("/limits");
    two.shows("publishes a ration");
    two.enter("/login");
    two.shows("exarch attach");
    one.enter("/rewind");
    one.press("\r");
    let rewound = |line: &Value| !rows(line, "rewound").is_empty();
    soon("rewind", || {
        there.record().iter().any(rewound).then_some(())
    });
    one.enter("/clear");
    there.decided("clear");
    one.enter("/new other");
    there.decided("birth");
    two.shows("other");
    two.enter("/focus other");
    two.enter("/dismiss");
    there.decided("dismiss");
    // The agent that this one looked at has been dismissed.
    two.enter("/quit");
    for window in [&mut one, &mut two] {
        let (well, screen) = window.ended();
        assert!(well && screen.contains("has quit"), "{screen}");
    }
    assert!(there.living().contains("no exarchate lives at 'there'"));
    let sockets = there.ssh.home().join(".local/state/exarch/windows");
    assert_eq!(std::fs::read_dir(sockets).unwrap().count(), 0);
}

#[test]
fn a_window_keeps_a_replica_only_of_a_place_that_says_so() {
    let Some(there) = Machines::new(|_, _| "SAY heard".into()) else {
        return;
    };
    let name = there.start("");
    let folder = there.lap.path().join(".local/state/exarch/windows");
    let visit = |words: &str| {
        let mut window = there.attach(&[]);
        window.shows("scripted");
        window.enter(words);
        there.posted(words, 1);
        window.shows("heard");
        window.enter("/detach");
        assert!(window.ended().0);
    };
    visit("marmalade");
    assert!(!folder.exists());

    let config = there.lap.path().join(".config/exarch/config.ral");
    let source = std::fs::read_to_string(&config).unwrap();
    let source = source.replace("cwd: '/'", "cwd: '/', replica: true");
    std::fs::write(config, source).unwrap();
    for words in ["parsley", "sage"] {
        visit(words);
        let kept = std::fs::read_to_string(folder.join(format!("{name}.jsonl"))).unwrap();
        assert!(kept.contains(words) && log_in(&there.ssh.home()).starts_with(&kept));
    }
}

#[test]
fn a_window_that_is_frozen_killed_or_cut_off_leaves_the_exarchate_and_the_others_alone() {
    let Some(there) = Machines::new(|_, _| "SAY heard".into()) else {
        return;
    };
    let name = there.start("");
    let [frozen, mut killed, mut cut] = [(); 3].map(|()| there.attach(&[]));
    for pane in [&frozen, &killed, &cut] {
        pane.shows("scripted");
    }
    kill_process(frozen.pid(), Signal::STOP).unwrap();
    kill_process(killed.pid(), Signal::KILL).unwrap();
    killed.child.wait().unwrap();
    cut.enter("marmalade");
    there.posted("marmalade", 1);
    cut.shows("heard");
    kill_process(frozen.pid(), Signal::CONT).unwrap();
    frozen.shows("heard");

    // The link of a window is lost, and cannot be had again for a while.
    let client = there.ssh.home().with_file_name("ssh.conf");
    let away = client.with_extension("away");
    std::fs::rename(&client, &away).unwrap();
    lose_link(&cut);
    cut.shows("no link to there since ");
    cut.enter("/quit");
    cut.shows("could not be told to end");
    cut.enter("parsley");
    cut.shows("not sent: there is no link");
    // The words are in the box, for as long as it takes.
    std::fs::rename(&away, &client).unwrap();
    soon("parsley", || {
        cut.press("\r");
        (there.posts("parsley") == 1).then_some(())
    });
    // An open picker asks anew once the link is back.
    cut.enter("/model");
    cut.shows("second");
    keep_endpoint(&there.ssh.home(), "newcomer", &there.model);
    lose_link(&cut);
    cut.shows("newcomer");
    cut.press(ESC);
    let back = format!("exarch attach {name} --at there");
    let history = there
        .lap
        .path()
        .join(".local/state/exarch/prompt-history.json");
    let kept = || std::fs::read_to_string(&history).unwrap();

    // A terminal that closes leaves the exarchate too, and the draft here.
    let mut closed = there.attach(&[&name]);
    closed.shows("heard");
    closed.press_for("thyme", "thyme");
    // The reading thread has the other handle, which the end of the window ends.
    kill_process(closed.pid(), Signal::HUP).unwrap();
    closed.keys = None;
    let _ = closed.ended();
    assert!(kept().contains("thyme"), "{}", kept());

    let mut left = there.attach(&[&name[..12]]);
    left.shows("heard");
    left.enter("sage");
    left.enter("/detach");
    let (well, screen) = left.ended();
    assert!(well && screen.contains(&back), "{screen}");
    there.posted("sage", 1);
    assert_eq!(there.posts("parsley"), 1);
    assert!(there.living().contains(&name));

    // One whose exarchate is no more ends, and keeps the draft.
    cut.press_for("chervil", "chervil");
    end(std::slice::from_ref(&name));
    let (well, screen) = cut.ended();
    let gone = format!("no exarchate {name} answers");
    assert!(!well && screen.contains(&gone), "{screen}");
    assert!(kept().contains("chervil"), "{}", kept());
}

/// Tries each path in the file `go`, once there is one.
const THIEF: &str = r#"
import os, socket, time
while not os.path.exists("go"): time.sleep(0.05)
time.sleep(0.2)
for path in open("go").read().split():
    try:
        socket.socket(socket.AF_UNIX).connect(path)
        print("reached", path)
    except OSError as why:
        print("refused", path, why)
print("tried all")
"#;

/// Whether this machine has python, which can connect to a socket as a shell cannot.
fn python() -> bool {
    let there = Path::new("/usr/bin/python3").exists();
    if !there {
        ral_core::errln!("skipped: no python3 to connect with");
    }
    there
}

/// Have the thieves in `work` try `paths`.
fn go(work: &Path, paths: &[PathBuf]) {
    let paths: Vec<_> = paths.iter().map(|path| path.to_str().unwrap()).collect();
    std::fs::write(work.join("go.new"), paths.join("\n")).unwrap();
    std::fs::rename(work.join("go.new"), work.join("go")).unwrap();
}

/// The last command's report on the paths it tried.
fn tried(model: &Model, times: usize) -> String {
    soon("end of the trial", || {
        let heard = model.heard();
        (heard.matches("tried all").count() == times).then(|| {
            let at = heard[..heard.rfind("tried all").unwrap()].rfind("begin");
            heard[at.unwrap()..].to_owned()
        })
    })
}

const CONFINING: [&str; 5] = [
    "reasonable",
    "minimal",
    "confined",
    "read-only",
    "edit-only",
];

/// Loose the thief, and then answer `done`.
fn answers(done: &'static str) -> impl Fn(&str, usize) -> String {
    move |last, _| {
        if last.contains("begin") {
            "python3 thief.py"
        } else {
            done
        }
        .into()
    }
}

/// By every name of it, its own exarchate's and that of an exarchate which begins only while it
/// runs; although an `--extend` opens the state folder.
#[test]
fn no_confined_command_connects_to_the_socket_of_an_exarchate_here() {
    if !python() {
        return;
    }
    let home = Home::new();
    let work = home.path().join("work");
    let kept = home.path().join("kept");
    for dir in [&kept, &home.path().join(".local")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let state = home.path().join(".local/state");
    std::os::unix::fs::symlink(&kept, &state).unwrap();
    let model = Model::new(answers("SAY done"));
    declare(home.path(), &["none".into()], "/", &model);
    std::fs::write(work.join("thief.py"), THIEF).unwrap();
    std::fs::write(home.path().join("prompt"), "begin").unwrap();
    let extend = home.path().join("extend.ral");
    let all = format!(
        "[`absolute '{}', `absolute '{}']",
        state.display(),
        kept.display()
    );
    let source = format!("return [allow: [read: {all}, write: {all}, run: [`name python3]]]\n");
    std::fs::write(&extend, source).unwrap();

    let start = |base: &str, flags: &[&str]| {
        let mut start = Command::new(EXARCH);
        start
            .args(["--detach", "--provider", "fake", "--model", "scripted"])
            .args(["--base", base])
            .args(flags)
            .stdin(Stdio::null())
            .current_dir(&work);
        at_home(&mut start, home.path());
        begun(&said(start.output().unwrap()))
    };
    let prompt = home.path().join("prompt");
    let flags = [
        "--extend",
        extend.to_str().unwrap(),
        "--file",
        prompt.to_str().unwrap(),
    ];
    for (times, base) in CONFINING.into_iter().chain(["dangerous"]).enumerate() {
        let own = start(base, &flags);
        soon("the thief", || {
            (!running(&["thief.py"]).is_empty()).then_some(())
        });
        let other = start("dangerous", &[]);
        let sockets: Vec<PathBuf> = [&own, &other]
            .iter()
            .flat_map(|name| {
                [&state, &kept].map(|state| state.join(format!("exarch/windows/{name}.sock")))
            })
            .collect();
        for socket in &sockets {
            assert!(std::os::unix::net::UnixStream::connect(socket).is_ok());
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                (mode(socket), mode(socket.parent().unwrap())),
                (0o600, 0o700)
            );
        }
        go(&work, &sockets);
        let heard = tried(&model, times + 1);
        std::fs::remove_file(work.join("go")).unwrap();
        end(&[own, other]);
        let count = |verdict: &str| heard.matches(verdict).count();
        // Without a grant nothing is denied, and the trial shows what it can.
        let expected = if base == "dangerous" { (4, 0) } else { (0, 4) };
        assert_eq!(
            (count("reached /"), count("refused /")),
            expected,
            "{base}: {heard}"
        );
    }
}

/// The engine at a place leaves its own machine's sockets out.
#[test]
fn no_confined_command_at_a_place_connects_to_the_socket_of_an_exarchate_there() {
    if !python() {
        return;
    }
    let Some(there) = Machines::new(answers("exarch-agents `reply 'done'")) else {
        return;
    };
    let work = there.work();
    std::fs::write(work.join("thief.py"), THIEF).unwrap();
    let place = there.ssh.argv(&[EXARCH]);
    declare(
        there.lap.path(),
        &place,
        work.to_str().unwrap(),
        &there.model,
    );
    let sockets = there.ssh.home().join(".local/state/exarch/windows");
    for (times, base) in CONFINING.into_iter().chain(["dangerous"]).enumerate() {
        let mut agent = there
            .exarch(&["--at", "there", "--prompt", "begin", "--base", base])
            .args(["--provider", "fake", "--model", "scripted"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(there.lap.path().join("said")).unwrap())
            .spawn()
            .unwrap();
        soon("the thief", || {
            if agent.try_wait().unwrap().is_some() {
                let said = std::fs::read_to_string(there.lap.path().join("said"));
                panic!("the agent ended: {}", said.unwrap());
            }
            (!running(&["thief.py"]).is_empty()).then_some(())
        });
        // Begun after the command, whose engine has made the folder.
        let name = there.start("");
        go(&work, &[sockets.join(format!("{name}.sock"))]);
        let heard = tried(&there.model, times + 1);
        std::fs::remove_file(work.join("go")).unwrap();
        agent.wait().unwrap();
        let expected = if base == "dangerous" {
            "reached /"
        } else {
            "refused /"
        };
        assert!(heard.contains(expected), "{base}: {heard}");
    }
}

#[test]
fn a_start_tells_its_window_what_it_skipped_and_a_visitor_leaves_the_exarchate_be() {
    let here = ScriptedHome::new();
    std::fs::create_dir(here.home.path().join("work/AGENTS.md")).unwrap();
    let first = here.open(&FAKE);
    first.shows("skipped");
    let dir = here.home.folders().remove(0);
    let mut visitor = Pane::open(&mut here.exarch(&["--resume", dir.to_str().unwrap()]));
    visitor.shows("fake/scripted");
    visitor.enter("/detach");
    let (well, screen) = visitor.ended();
    assert!(well && screen.contains("You have left"), "{screen}");
}
