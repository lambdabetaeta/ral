//! An exarchate started over `--serve` or by `--detach`, the test being its window: on every
//! system, over pipes.

use crate::model::{Model, declare, keep_catalog, soon};
use ral_core::test_helper::eventually;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use tempfile::TempDir;

const EXARCH: &str = env!("CARGO_BIN_EXE_exarch");
const FLAGS: [&str; 6] = [
    "--provider",
    "fake",
    "--model",
    "scripted",
    "--base",
    "dangerous",
];
const KEY: &str = "key-that-must-not-show-7f3a";
const GONE: &str = "key-of-a-service-gone-91bc";

/// A home of the test's own; whatever still lives there ends with it.
pub(crate) struct Home(TempDir);

impl Home {
    pub(crate) fn new() -> Self {
        // A socket's path is short, and macOS's temporary folder is not.
        let home = if cfg!(unix) {
            tempfile::tempdir_in("/tmp")
        } else {
            tempfile::tempdir()
        };
        let home = home.unwrap();
        std::fs::create_dir(home.path().join("work")).unwrap();
        Self(home)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }

    fn at(&self, sub: &str) -> PathBuf {
        self.path().join(sub)
    }

    fn exarch(&self, args: &[&str]) -> Command {
        let mut exarch = Command::new(EXARCH);
        exarch.args(args).current_dir(self.at("work")).env_clear();
        let system = ["PATH", "SystemRoot", "SystemDrive", "windir", "TEMP", "TMP"];
        exarch.envs(
            system
                .iter()
                .filter_map(|&var| Some((var, std::env::var_os(var)?))),
        );
        for var in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            exarch.env(var, self.path());
        }
        exarch
            .env("XDG_CONFIG_HOME", self.at(".config"))
            .env("XDG_STATE_HOME", self.at(".local/state"))
            .env("XDG_CACHE_HOME", self.at(".cache"))
            .env("FAKE_API_KEY", KEY);
        exarch
    }

    fn listed(&self) -> String {
        let done = self.exarch(&["list"]).output().unwrap();
        assert!(done.status.success(), "{done:?}");
        String::from_utf8(done.stdout).unwrap()
    }

    /// The folders of the exarchates of every project.
    pub(crate) fn folders(&self) -> Vec<PathBuf> {
        self.folders_in(".local/state")
    }

    fn folders_in(&self, state: &str) -> Vec<PathBuf> {
        let dirs = |of: &Path| -> Vec<PathBuf> {
            let entries = std::fs::read_dir(of).into_iter().flatten().flatten();
            let paths = entries.map(|entry| entry.path());
            paths.filter(|path| path.is_dir()).collect()
        };
        (dirs(&self.at(state).join("exarch")).iter())
            .filter(|project| {
                !["windows", "credentials"]
                    .iter()
                    .any(|own| project.ends_with(own))
            })
            .flat_map(|project| dirs(project))
            .collect()
    }
}

/// Told to quit through a window of its own, which holds for a resumed one too.
impl Drop for Home {
    fn drop(&mut self) {
        for state in [".local/state", &deep()] {
            for folder in self.folders_in(state).iter().filter(|folder| held(folder)) {
                self.quit(state, folder);
            }
        }
        #[cfg(unix)]
        open_folders(self.path());
    }
}

/// `TempDir` cannot remove a folder of mode 0, as a confined `mv` leaves of a masked one.
#[cfg(unix)]
fn open_folders(dir: &Path) {
    let owner = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    let _ = std::fs::set_permissions(dir, owner);
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open_folders(&entry.path());
        }
    }
}

impl Home {
    fn quit(&self, state: &str, folder: &Path) {
        let window = self
            .exarch(&["window", &name(folder)])
            .env("XDG_STATE_HOME", self.at(state))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn();
        let Ok(mut window) = window else { return };
        if let Some(out) = window.stdin.as_mut() {
            let _ = writeln!(out, "{}\n{{\"quit\":{{}}}}", hello());
        }
        let _ = eventually(Duration::from_secs(10), || (!held(folder)).then_some(()));
        let _ = window.kill();
        let _ = window.wait();
    }
}

/// Whether the exarchate of `folder` lives.
fn held(folder: &Path) -> bool {
    let lock = std::fs::File::options()
        .write(true)
        .open(folder.join("run.lock"));
    lock.is_ok_and(|lock| lock.try_lock().is_err())
}

/// A state folder so long that no socket's path fits in it.
fn deep() -> String {
    "s".repeat(100)
}

/// The first line of a window, each of its own name.
fn hello() -> String {
    static WINDOWS: AtomicU32 = AtomicU32::new(0);
    let window = WINDOWS.fetch_add(1, Ordering::Relaxed);
    format!(r#"{{"hello":{{"shape":34,"window":"{window:032x}"}}}}"#)
}

fn post(text: &str) -> String {
    format!(
        r#"{{"numbered_action":{{"number":1,"agent":0,"action":{{"post":{{"text":"{text}"}}}}}}}}"#
    )
}

/// A process that speaks a window's stream: `--serve`, or the carrier `window`.
struct Stream {
    child: Child,
    /// `None` once the window's end is closed.
    out: Option<ChildStdin>,
    lines: Receiver<String>,
    heard: String,
}

impl Stream {
    fn open(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdin.take();
        let input = BufReader::new(child.stdout.take().unwrap());
        let (line, lines) = mpsc::channel();
        std::thread::spawn(move || {
            input
                .lines()
                .map_while(Result::ok)
                .filter(|said| said != r#"{"beat":{}}"#)
                .try_for_each(|said| line.send(said))
        });
        let mut stream = Self {
            child,
            out,
            lines,
            heard: String::new(),
        };
        stream.send(&hello());
        stream
    }

    /// One whose stdout nobody reads.
    fn silent(command: &mut Command) -> Self {
        let mut child = command.spawn().unwrap();
        let out = child.stdin.take();
        Self {
            child,
            out,
            lines: mpsc::channel().1,
            heard: String::new(),
        }
    }

    fn serve(home: &Home) -> Self {
        Self::open(home.exarch(&["--serve"]).args(FLAGS))
    }

    fn send(&mut self, word: &str) {
        let out = self.out.as_mut().expect("the window's end is open");
        writeln!(out, "{word}").unwrap();
    }

    fn post(&mut self, text: &str) {
        self.send(&post(text));
    }

    /// The next line that holds `word`.
    fn until(&mut self, word: &str) -> String {
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(30));
            let line = line.unwrap_or_else(|why| panic!("no {word}: {why}\n{}", self.heard));
            self.heard.push_str(&line);
            self.heard.push('\n');
            if line.contains(word) {
                return line;
            }
        }
    }

    /// Read the fixed information from the greeting.
    fn info(&mut self) -> Value {
        let mut greeting: Value = serde_json::from_str(&self.until(r#"{"greeting""#)).unwrap();
        greeting["greeting"]["run_info"].take()
    }

    /// Its folder.
    fn greeted(&mut self) -> PathBuf {
        self.info()["run"].as_str().unwrap().into()
    }

    fn close(&mut self) {
        self.out = None;
    }

    fn ended(&mut self) -> bool {
        soon("end of the exarchate", || self.child.try_wait().unwrap()).success()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn name(dir: &Path) -> String {
    dir.file_name().unwrap().to_str().unwrap().to_owned()
}

fn model(home: &Home) -> Model {
    let model = Model::new(|last, before| {
        if before == 0 && last.contains("environment") {
            "echo !{str !{env}}".into()
        } else {
            "SAY parsnip".into()
        }
    });
    declare(home.path(), &["none".into()], "/", &model);
    model
}

#[test]
fn an_exarchate_with_words_outlives_its_starter_and_is_quit_from_another_window() {
    let home = Home::new();
    let model = Model::new(|last, _| {
        if last.contains("again") {
            "echo coriander".into()
        } else if last.contains("coriander") {
            "SAY turnip".into()
        } else {
            "SAY parsnip".into()
        }
    });
    declare(home.path(), &["none".into()], "/", &model);
    let mut starter = Stream::serve(&home);
    let name = name(&starter.greeted());
    starter.post("marmalade");
    starter.until("parsnip");
    starter.close();
    std::thread::sleep(Duration::from_millis(500));
    assert!(starter.child.try_wait().unwrap().is_none());
    assert!(home.listed().contains(&name));
    let mut other = Stream::open(&mut home.exarch(&["window", &name]));
    other.greeted();
    // Interrupting the starter leaves the established exarchate working.
    other.post("again");
    other.until("turnip");
    other.send(r#"{"quit":{}}"#);
    other.until(r#"{"ended""#);
    other.close();
    assert!(starter.ended());
}

#[test]
fn an_exarchate_to_which_nothing_was_said_ends_with_its_starter_and_leaves_nothing() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    starter.greeted();
    starter.close();
    assert!(starter.ended());
    assert_eq!(home.folders(), Vec::<PathBuf>::new());
}

#[test]
fn closing_the_starter_before_the_greeting_cancels_startup() {
    let home = Home::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = home.at(".config/exarch");
    std::fs::create_dir_all(&config).unwrap();
    let source = format!(
        "return [\n  providers: [fake: [endpoint: 'http://127.0.0.1:{port}/v1/', protocol: \
         'completions']],\n]\n"
    );
    std::fs::write(config.join("config.ral"), source).unwrap();
    // Without `--provider` the model is looked for in the listings, which this one holds back.
    let mut starter = Stream::open(&mut home.exarch(&["--serve", "--model", "scripted"]));
    let (asked, asking) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let listing = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = BufReader::new(&stream).lines();
        while request.next().is_some_and(|line| !line.unwrap().is_empty()) {}
        asked.send(()).unwrap();
        released.recv().unwrap();
        let models = r#"{"object":"list","data":[{"id":"scripted","object":"model"}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{models}",
            models.len()
        )
        .unwrap();
    });
    asking.recv_timeout(Duration::from_secs(30)).unwrap();
    starter.close();
    std::thread::sleep(Duration::from_millis(500));
    release.send(()).unwrap();
    listing.join().unwrap();
    assert!(!starter.ended());
    assert_eq!(home.folders(), Vec::<PathBuf>::new());
}

/// Its process goes, and with it whatever lock that holds.
#[cfg(target_os = "linux")]
#[test]
fn an_exarchate_that_waits_for_the_vault_ends_with_its_starter() {
    use std::os::unix::fs::OpenOptionsExt;
    let home = Home::new();
    let _model = model(&home);
    let kept = home.at(".local/state/exarch/credentials");
    let mut make = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.recursive(true).create(&kept).unwrap();
    let keys = kept.join("keys.json");
    let made = Command::new("mkfifo").arg(&keys).status();
    assert!(made.unwrap().success());
    // No password manager, so the keys are looked for in that file.
    let mut command = home.exarch(&["--serve"]);
    command
        .args(FLAGS)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere");
    let mut starter = Stream::open(&mut command);
    let mut options = std::fs::File::options();
    options.write(true).custom_flags(libc::O_NONBLOCK);
    // It opens once somebody reads.
    let _hung = soon("reading of the vault", || options.open(&keys).ok());
    starter.close();
    assert!(!starter.ended());
}

#[test]
fn no_key_is_in_the_stream_the_log_or_the_environment_of_the_served_one() {
    let home = Home::new();
    let model = model(&home);
    // As a starter hands them on, one for a service that `config.ral` declares no more.
    let mut command = home.exarch(&["--serve"]);
    command
        .args(FLAGS)
        .env("GONE_API_KEY", GONE)
        .env("EXARCH_KEYS", "FAKE_API_KEY,GONE_API_KEY");
    let mut starter = Stream::open(&mut command);
    let dir = starter.greeted();
    #[cfg(target_os = "linux")]
    match std::fs::read(format!("/proc/{}/environ", starter.child.id())) {
        Ok(environ) => {
            let environ = String::from_utf8_lossy(&environ);
            assert!(!environ.contains(KEY) && !environ.contains(GONE));
        }
        // It is sealed, as whoever holds a key is.
        Err(why) => assert_eq!(why.kind(), std::io::ErrorKind::PermissionDenied),
    }
    starter.post("print the environment");
    starter.until("parsnip");
    // Its account, whose key is in no store, is there for whoever asks.
    let mut other = Stream::open(&mut home.exarch(&["window", &name(&dir)]));
    other.greeted();
    for window in [&mut starter, &mut other] {
        window.send(r#"{"ask":{"number":1,"question":"models"}}"#);
        let listed = window.until(r#"{"loaded""#);
        assert!(listed.contains(r#""id":"fake""#), "{listed}");
        let upstreams = r#"{"upstreams":{"account":"fake","model":"scripted"}}"#;
        window.send(&format!(
            r#"{{"ask":{{"number":2,"question":{upstreams}}}}}"#
        ));
        window.until(r#"{"upstreams""#);
        window.send(r#"{"ask":{"number":3,"question":"limits"}}"#);
        window.until(r#"["fake",{"Ok":[]}]"#);
    }
    let log = std::fs::read_to_string(dir.join("record.jsonl")).unwrap();
    // The agent's command has printed its environment there.
    assert!(
        model.heard().contains("XDG_STATE_HOME"),
        "{}",
        model.heard()
    );
    for said in [&starter.heard, &other.heard, &log] {
        for secret in [KEY, GONE, "EXARCH_KEYS"] {
            assert!(!said.contains(secret), "{secret}: {said}");
        }
    }
}

/// The first blank says that ssh has asked for all that it wants, and the next that the link lives.
#[cfg(unix)]
#[test]
fn a_link_speaks_before_the_exarchate_greets_and_while_that_takes_long() {
    use std::io::Read as _;
    let home = Home::new();
    // It is asked for nothing, and only makes the folder.
    home.listed();
    let name = "2026-12-24-101502-4711";
    let socket = home
        .at(".local/state/exarch/windows")
        .join(format!("{name}.sock"));
    let _mute = std::os::unix::net::UnixListener::bind(socket).unwrap();
    let mut link = home
        .exarch(&["window", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = [0; 2];
    let read = link.stdout.as_mut().unwrap().read_exact(&mut said);
    let _ = link.kill();
    let _ = link.wait();
    read.unwrap();
    assert_eq!(said, *b"  ");
}

#[test]
fn a_detached_exarchate_is_named_once_the_prompt_is_in_its_log() {
    let home = Home::new();
    let _model = model(&home);
    std::fs::create_dir_all(home.at("work/AGENTS.md")).unwrap();
    let done = home
        .exarch(&["--detach", "--prompt", "quince-7c1d"])
        .args(FLAGS)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let told = String::from_utf8_lossy(&done.stderr);
    assert_eq!(told.matches("AGENTS.md").count(), 1, "{told}");
    let said = String::from_utf8(done.stdout).unwrap();
    let name = said.trim_end().strip_prefix("work ").expect("its folder");
    let folders = home.folders();
    let folder = folders
        .iter()
        .find(|folder| self::name(folder) == name)
        .unwrap();
    let log = std::fs::read_to_string(folder.join("record.jsonl")).unwrap();
    assert!(log.contains("quince-7c1d"), "{log}");
    assert!(home.listed().contains(name));
    #[cfg(target_os = "linux")]
    {
        // A fresh exarchate's folder is named after its own process.
        let pid = name.split('-').nth(4).expect("a pid in the name");
        let lines: Vec<_> = (std::iter::once(pid))
            .filter_map(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
            .map(|line| String::from_utf8_lossy(&line).into_owned())
            .collect();
        assert!(
            lines.iter().any(|line| line.contains("--serve")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("quince")),
            "{lines:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_started_exarchate_holds_no_descriptor_that_its_caller_had_open() {
    use std::os::fd::{AsRawFd as _, BorrowedFd};
    use std::os::unix::process::CommandExt as _;

    let home = Home::new();
    let _model = model(&home);
    let lock = std::fs::File::create(home.at("lock")).unwrap();
    lock.lock().unwrap();
    let handed = lock.as_raw_fd();
    let mut command = home.exarch(&["--detach"]);
    command.args(FLAGS);
    // SAFETY: `fcntl` alone runs between fork and exec, on a descriptor that outlives the spawn.
    unsafe {
        command.pre_exec(move || {
            let fd = BorrowedFd::borrow_raw(handed);
            Ok(rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty())?)
        });
    }
    let done = command.output().unwrap();
    assert!(done.status.success(), "{done:?}");
    drop(lock);
    std::fs::File::open(home.at("lock"))
        .unwrap()
        .try_lock()
        .expect("the lock is free");
}

#[test]
fn a_starter_that_stops_reading_holds_up_no_quit_from_another_window() {
    let home = Home::new();
    let model = Model::new(|_, _| format!("SAY {}", "long ".repeat(1 << 18)));
    declare(home.path(), &["none".into()], "/", &model);
    let mut command = home.exarch(&["--serve"]);
    command
        .args(FLAGS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    // Nobody reads it, and the starter's end stays open.
    let mut starter = Stream::silent(&mut command);
    starter.send(&hello());
    starter.post("marmalade");
    let folder = soon("answer in the log", || {
        let folder = home.folders().pop()?;
        let log = std::fs::metadata(folder.join("record.jsonl")).ok()?;
        (log.len() > 1 << 20).then_some(folder)
    });
    let mut other = Stream::open(&mut home.exarch(&["window", &name(&folder)]));
    other.greeted();
    other.send(r#"{"quit":{}}"#);
    other.until(r#"{"ended""#);
    other.close();
    eventually(Duration::from_secs(10), || {
        starter.child.try_wait().unwrap()
    })
    .expect("the process ends");
    let lock = std::fs::File::options()
        .write(true)
        .open(folder.join("run.lock"))
        .unwrap();
    lock.try_lock().expect("the lock is free");
}

#[test]
fn without_a_socket_an_exarchate_is_its_starters_alone() {
    let state = deep();
    let home = Home::new();
    keep_catalog(&home.at(&state));
    let _model = model(&home);
    let exarch = |args: &[&str]| {
        let mut exarch = home.exarch(args);
        exarch.env("XDG_STATE_HOME", home.at(&state)).args(FLAGS);
        exarch
    };

    let mut starter = Stream::open(&mut exarch(&["--serve"]));
    let info = starter.info();
    let why = info["alone"].as_str().expect("it is told");
    assert!(why.contains("XDG_STATE_HOME"), "{why}");
    starter.post("marmalade");
    starter.until("parsnip");
    starter.close();
    assert!(starter.ended());
    assert_eq!(home.folders_in(&state).len(), 1);

    let done = exarch(&["--detach", "--prompt", "hi"]).output().unwrap();
    assert!(!done.status.success(), "{done:?}");
    let told = String::from_utf8_lossy(&done.stderr);
    assert!(told.contains("no window could ever come"), "{told}");
    soon("end of the refused one", || {
        (home.folders_in(&state).len() == 1).then_some(())
    });
}

#[test]
fn an_exarchate_whose_first_words_never_came_ends_with_its_starter() {
    let home = Home::new();
    let _model = model(&home);
    let words = home.at("words");
    std::fs::write(&words, "long ".repeat(1 << 22)).unwrap();
    let mut starter = home
        .exarch(&["--detach", "--file"])
        .arg(&words)
        .args(FLAGS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    soon("log", || {
        (home
            .folders()
            .iter()
            .any(|dir| dir.join("record.jsonl").exists()))
        .then_some(())
    });
    starter.kill().unwrap();
    starter.wait().unwrap();
    soon("end of what nobody was told of", || {
        home.folders().is_empty().then_some(())
    });
}

/// Its earlier words are not those that it was woken for.
#[test]
fn a_resumed_exarchate_whose_words_never_came_ends_with_its_starter() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    starter.send(r#"{"quit":{}}"#);
    starter.until(r#"{"ended""#);
    starter.close();
    assert!(starter.ended());
    let mut woken = Stream::open(
        home.exarch(&["--serve", "--detach", "--words-follow", "--resume"])
            .arg(&dir),
    );
    woken.greeted();
    woken.close();
    assert!(woken.ended());
    assert!(!held(&dir));
}

#[test]
fn an_exarchate_to_which_nothing_was_said_is_not_resumed() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    let spoken = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    starter.send(r#"{"quit":{}}"#);
    starter.until(r#"{"ended""#);
    starter.close();
    assert!(starter.ended());
    let mut killed = Stream::open(home.exarch(&["--serve", "--detach"]).args(FLAGS));
    let silent = killed.greeted();
    killed.child.kill().unwrap();
    killed.child.wait().unwrap();

    let resume = |args: &[&str]| {
        let mut exarch = home.exarch(&["--detach", "--prompt", "quince-7c1d", "--resume"]);
        exarch.args(args).args(["--base", "dangerous"]);
        exarch.output().unwrap()
    };
    let named = resume(&[silent.to_str().unwrap()]);
    assert!(!named.status.success(), "{named:?}");
    let told = String::from_utf8_lossy(&named.stderr);
    assert!(told.contains("nothing was ever said"), "{told}");
    let done = resume(&[]);
    assert!(done.status.success(), "{done:?}");
    let log = std::fs::read_to_string(spoken.join("record.jsonl")).unwrap();
    assert!(log.contains("quince-7c1d"), "{log}");
}

#[test]
fn a_detached_exarchate_without_a_socket_is_refused_before_it_is_resumed() {
    let state = deep();
    let home = Home::new();
    keep_catalog(&home.at(&state));
    let model = Model::new(|_, _| "sleep 60".into());
    declare(home.path(), &["none".into()], "/", &model);
    let exarch = |args: &[&str]| {
        let mut exarch = home.exarch(args);
        exarch.env("XDG_STATE_HOME", home.at(&state));
        exarch
    };
    let mut starter = Stream::open(exarch(&["--serve"]).args(FLAGS));
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("sleep 60");
    starter.child.kill().unwrap();
    starter.child.wait().unwrap();
    let log = || std::fs::read_to_string(dir.join("record.jsonl")).unwrap();
    let before = log();
    let scratch = std::fs::read_dir(home.at(".cache/exarch/scratch")).unwrap();
    let scratch = (scratch.flatten().map(|entry| entry.path()))
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::write(scratch.join("kept"), "").unwrap();

    for words in [&["--continue"][..], &["--prompt", "hi"]] {
        let done = exarch(&["--detach", "--resume", "--base", "dangerous"])
            .args(words)
            .output()
            .unwrap();
        assert!(!done.status.success(), "{done:?}");
        let told = String::from_utf8_lossy(&done.stderr);
        assert!(told.contains("no window could ever come"), "{told}");
        assert_eq!(log(), before);
        assert!(scratch.join("kept").exists());
    }
}

#[test]
fn the_first_agent_is_not_dismissed_over_the_wire_and_takes_the_resumed_words() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    starter.send(r#"{"numbered_action":{"number":2,"agent":0,"action":{"command":"dismiss"}}}"#);
    starter.until("first agent, and stays");
    starter.send(r#"{"quit":{}}"#);
    starter.until(r#"{"ended""#);
    starter.close();
    assert!(starter.ended());
    let done = home
        .exarch(&["--detach", "--prompt", "quince-7c1d", "--resume"])
        .arg(&dir)
        .args(["--base", "dangerous"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let log = std::fs::read_to_string(dir.join("record.jsonl")).unwrap();
    assert!(log.contains("quince-7c1d"), "{log}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_cannot_be_printed_is_told_on_stderr_and_so_is_what_the_start_skipped() {
    let home = Home::new();
    let _model = model(&home);
    std::fs::create_dir_all(home.at("work/AGENTS.md")).unwrap();
    let full = std::fs::File::options().write(true).open("/dev/full");
    let done = home
        .exarch(&["--detach"])
        .args(FLAGS)
        .stdout(full.unwrap())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!done.status.success());
    let told = String::from_utf8_lossy(&done.stderr);
    let folders = home.folders();
    assert!(told.contains(&name(&folders[0])), "{told}");
    assert_eq!(told.matches("AGENTS.md").count(), 1, "{told}");
}

#[test]
fn a_refused_start_names_exarch_once_on_each_line() {
    let home = Home::new();
    let _model = model(&home);
    let done = home
        .exarch(&["--detach", "--provider", "fake", "--model", "scripted"])
        .args(["--base", "nope"])
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&done.stderr);
    assert!(told.contains("unknown profile"), "{told}");
    assert_eq!(told.matches("exarch:").count(), 1, "{told}");
}

#[test]
fn an_unreadable_sign_in_store_is_told_once_by_a_starter() {
    let home = Home::new();
    let state = home.at(".local/state/exarch");
    std::fs::create_dir_all(&state).unwrap();
    // Moved into its folder at the start.
    std::fs::write(state.join("oauth.json"), "garbage").unwrap();
    let done = home.exarch(&["--detach"]).output().unwrap();
    let told = String::from_utf8_lossy(&done.stderr);
    assert_eq!(told.matches("no sign-in was read").count(), 1, "{told}");
}

#[cfg(unix)]
#[test]
fn a_persona_on_the_starters_stdin_is_refused_and_not_dropped() {
    let home = Home::new();
    let _model = model(&home);
    let persona = home.at("persona");
    std::fs::write(&persona, "Be terse.").unwrap();
    let done = home
        .exarch(&["--detach", "--system", "/dev/stdin"])
        .args(FLAGS)
        .stdin(std::fs::File::open(&persona).unwrap())
        .output()
        .unwrap();
    assert!(!done.status.success(), "{done:?}");
    let told = String::from_utf8_lossy(&done.stderr);
    assert!(told.contains("holds no text"), "{told}");
}

#[test]
fn a_folder_without_a_machine_is_refused_at_once() {
    let home = Home::new();
    let done = home.exarch(&["--folder=/tmp"]).output().unwrap();
    assert!(!done.status.success(), "{done:?}");
    let told = String::from_utf8_lossy(&done.stderr);
    assert!(told.contains("--vm"), "{told}");
}

#[cfg(windows)]
#[test]
fn a_place_is_refused_from_windows_before_a_resume_is_looked_for() {
    let home = Home::new();
    let args = ["--prompt=marmalade", "--at=box", "--resume"];
    let done = home.exarch(&args).output().unwrap();
    assert!(!done.status.success(), "{done:?}");
    let told = String::from_utf8_lossy(&done.stderr);
    assert!(told.contains("--at box is unavailable"), "{told}");
}

/// Long enough that an exarchate with `--exarchate-idle 2s` has had it.
const PAST_IDLE: Duration = Duration::from_secs(4);

#[test]
fn an_exarchate_left_alone_dissolves_itself_and_being_listed_does_not_keep_it() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::open(
        home.exarch(&["--serve", "--exarchate-idle", "2s"])
            .args(FLAGS),
    );
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    std::thread::sleep(PAST_IDLE);
    assert!(held(&dir), "a window holds it");
    starter.close();
    assert!(home.listed().contains(&name(&dir)));
    soon("end of an exarchate that is only listed", || {
        (!home.listed().contains(&name(&dir))).then_some(())
    });
    assert!(starter.ended());
    assert!(dir.join("record.jsonl").exists(), "it can be restored");
}

#[test]
fn how_long_one_lives_is_read_from_config_ral_which_the_flag_overrides() {
    let home = Home::new();
    let _model = model(&home);
    let config = home.at(".config/exarch/config.ral");
    let source = std::fs::read_to_string(&config).unwrap();
    let source = source.replace("return [\n", "return [\n  exarchate-idle: '1s',\n");
    std::fs::write(&config, source).unwrap();
    let begin = |flags: &[&str]| {
        let mut starter = Stream::open(home.exarch(&["--serve"]).args(FLAGS).args(flags));
        let dir = starter.greeted();
        starter.post("marmalade");
        starter.until("parsnip");
        starter.close();
        (starter, dir)
    };
    let (_stays, never) = begin(&["--exarchate-idle", "never"]);
    let (mut goes, by_file) = begin(&[]);
    assert!(goes.ended());
    assert!(!held(&by_file));
    std::thread::sleep(PAST_IDLE);
    assert!(held(&never));
}

#[test]
fn a_command_in_the_background_keeps_an_exarchate_until_it_ends() {
    let home = Home::new();
    let model = Model::new(|_, before| {
        if before == 0 {
            "spawn \"nap\" { sleep 7 }".into()
        } else {
            "SAY parsnip".into()
        }
    });
    declare(home.path(), &["none".into()], "/", &model);
    let mut starter = Stream::open(
        home.exarch(&["--serve", "--exarchate-idle", "2s"])
            .args(FLAGS),
    );
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    starter.close();
    std::thread::sleep(PAST_IDLE);
    assert!(held(&dir), "the command still runs");
    assert!(starter.ended());
}

/// `exarch dissolve`: what it says on stdout or, where it fails, on stderr.
fn dissolve(home: &Home, name: &str) -> Result<String, String> {
    let done = home.exarch(&["dissolve", name]).output().unwrap();
    let text = |said| String::from_utf8(said).unwrap();
    if done.status.success() {
        Ok(text(done.stdout))
    } else {
        Err(text(done.stderr))
    }
}

const DISSOLVED: &str = "The exarchate is dissolved; `--resume` restores it.\n";

#[test]
fn dissolve_ends_one_as_quit_does_and_it_is_resumed_at_once() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    let mut other = Stream::open(&mut home.exarch(&["window", &name(&dir)]));
    other.greeted();
    // An empty variable of a script does not mean the only one there is.
    dissolve(&home, "").unwrap_err();
    assert_eq!(dissolve(&home, "work").as_deref(), Ok(DISSOLVED));
    for mut window in [starter, other] {
        window.until(r#"{"ended""#);
    }
    let told = dissolve(&home, &name(&dir)).unwrap_err();
    assert!(told.contains("`--resume` restores"), "{told}");

    let done = home
        .exarch(&["--detach", "--prompt", "quince-7c1d", "--resume"])
        .arg(&dir)
        .args(["--base", "dangerous"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    assert_eq!(dissolve(&home, &name(&dir)).as_deref(), Ok(DISSOLVED));
    assert!(!held(&dir));
}

#[test]
fn dissolve_stops_one_at_work() {
    let home = Home::new();
    let model = Model::new(|_, _| "sleep 60".into());
    declare(home.path(), &["none".into()], "/", &model);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("sleep 60");
    // It would wait for a window that does not leave.
    starter.close();
    assert_eq!(dissolve(&home, &name(&dir)).as_deref(), Ok(DISSOLVED));
    assert!(starter.ended());
}

/// The end waits for a command that ignores the signal.
#[cfg(unix)]
#[test]
fn dissolve_of_one_that_is_ending_already_waits_for_that() {
    let home = Home::new();
    let model = Model::new(|_, _| "sh -c 'trap \"\" TERM; echo ready; sleep 60'".into());
    declare(home.path(), &["none".into()], "/", &model);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("sleep 60");
    std::thread::sleep(Duration::from_secs(1));
    starter.send(r#"{"quit":{}}"#);
    std::thread::sleep(Duration::from_millis(50));
    dissolve(&home, &name(&dir)).unwrap();
    assert!(starter.ended());
}

/// One that is stopped takes a connection and says nothing.
#[cfg(unix)]
#[test]
fn dissolve_waits_a_bounded_time_for_a_silent_one_and_does_not_kill_it() {
    let home = Home::new();
    let _model = model(&home);
    let mut starter = Stream::serve(&home);
    let dir = starter.greeted();
    starter.post("marmalade");
    starter.until("parsnip");
    let pid = i32::try_from(starter.child.id()).unwrap();
    let signal = |signal| {
        // SAFETY: a signal to a child of this test, which no one has waited for.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    };
    signal(libc::SIGSTOP);
    let told = dissolve(&home, &name(&dir));
    signal(libc::SIGCONT);
    let told = told.unwrap_err();
    assert!(told.contains("no greeting"), "{told}");
    assert!(held(&dir));
}
