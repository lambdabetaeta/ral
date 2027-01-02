//! A home of the test's own, and the starter of an app's exarchate over pipes.

use crate::model::{Model, declare, soon};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use tempfile::TempDir;

pub const KEY: &str = "key-that-must-not-show-7f3a";

pub struct Home(TempDir);

impl Home {
    pub fn new() -> Self {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::create_dir(home.path().join("work")).unwrap();
        Self(home)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn at(&self, sub: &str) -> PathBuf {
        self.path().join(sub)
    }

    pub fn dir(&self, sub: &str) -> PathBuf {
        let dir = self.at(sub);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Nothing of the user's is in reach, the keychain's bus included.
    pub fn command(&self, binary: &str, flags: &[&str]) -> Command {
        let mut command = Command::new(binary);
        command
            .args(flags)
            .current_dir(self.at("work"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.at(".config"))
            .env("XDG_STATE_HOME", self.at(".local/state"))
            .env("XDG_CACHE_HOME", self.at(".cache"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere")
            .env("FAKE_API_KEY", KEY);
        command
    }

    /// The folders of `app`'s exarchates, of every project.
    pub fn folders(&self, app: &str) -> Vec<PathBuf> {
        let dirs = |of: &Path| -> Vec<PathBuf> {
            let entries = std::fs::read_dir(of).into_iter().flatten().flatten();
            let paths = entries.map(|entry| entry.path());
            paths.filter(|path| path.is_dir()).collect()
        };
        (dirs(&self.at(".local/state").join(app)).iter())
            .filter(|project| {
                !["windows", "credentials"]
                    .iter()
                    .any(|own| project.ends_with(own))
            })
            .flat_map(|project| dirs(project))
            .collect()
    }
}

/// A model that says each reply in its turn, and then `SAY parsnip`.
pub fn scripted(home: &Home) -> (Model, Sender<String>) {
    let (tell, told) = mpsc::channel::<String>();
    let model = Model::new(move |_, _| told.try_recv().unwrap_or_else(|_| "SAY parsnip".into()));
    declare(home.path(), &["none".into()], "/", &model);
    (model, tell)
}

/// The greeting identifies the window that numbers each action, even after resume.
pub fn hello() -> String {
    static WINDOWS: AtomicU32 = AtomicU32::new(0);
    let window = WINDOWS.fetch_add(1, Ordering::Relaxed);
    format!(r#"{{"hello":{{"shape":35,"window":"{window:032x}"}}}}"#)
}

pub struct Stream {
    pub child: Child,
    /// `None` once the window's end is closed.
    pub out: Option<ChildStdin>,
    /// The processes that hold the pipes in the starter's place, if any do.
    pub holders: Vec<Child>,
    lines: Receiver<String>,
    pub heard: String,
    number: u32,
}

fn piped(command: &mut Command) -> Child {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

impl Stream {
    pub fn open(mut command: Command) -> Self {
        let mut child = piped(&mut command);
        let (out, input) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Self::over(child, out, input, Vec::new())
    }

    /// One whose starter is a pair of processes, so that it can be killed.
    pub fn held(mut command: Command) -> Self {
        let (mut to, mut from) = (
            piped(&mut Command::new("cat")),
            piped(&mut Command::new("cat")),
        );
        let child = command
            .stdin(to.stdout.take().unwrap())
            .stdout(from.stdin.take().unwrap())
            .spawn()
            .unwrap();
        let (out, input) = (to.stdin.take().unwrap(), from.stdout.take().unwrap());
        Self::over(child, out, input, vec![to, from])
    }

    fn over(
        child: Child,
        out: ChildStdin,
        input: impl Read + Send + 'static,
        holders: Vec<Child>,
    ) -> Self {
        let (line, lines) = mpsc::channel();
        std::thread::spawn(move || {
            BufReader::new(input)
                .lines()
                .map_while(Result::ok)
                .filter(|said| said != r#"{"beat":{}}"#)
                .try_for_each(|said| line.send(said))
        });
        let mut stream = Self {
            child,
            out: Some(out),
            holders,
            lines,
            heard: String::new(),
            number: 0,
        };
        stream.send(&hello());
        stream
    }

    pub fn send(&mut self, word: &str) {
        let out = self.out.as_mut().expect("the window's end is open");
        writeln!(out, "{word}").unwrap();
    }

    pub fn act(&mut self, action: &str) {
        self.number += 1;
        let number = self.number;
        self.send(&format!(
            r#"{{"numbered_action":{{"number":{number},"agent":0,"action":{action}}}}}"#
        ));
    }

    pub fn post(&mut self, text: &str) {
        self.act(&format!(r#"{{"post":{{"text":"{text}"}}}}"#));
    }

    /// The next line that holds `word`.
    pub fn until(&mut self, word: &str) -> String {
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

    /// Its folder.
    pub fn greeted(&mut self) -> PathBuf {
        let greeting = self.until(r#"{"greeting""#);
        let greeting: serde_json::Value = serde_json::from_str(&greeting).unwrap();
        greeting["greeting"]["run_info"]["run"]
            .as_str()
            .unwrap()
            .into()
    }

    /// Have the agent run `command`, and wait for the words after it, `done`.
    pub fn run(&mut self, tell: &Sender<String>, command: &str, done: &str) {
        tell.send(command.into()).unwrap();
        tell.send(format!("SAY {done}")).unwrap();
        self.post("marmalade");
        self.until(done);
    }

    /// Tell the exarchate to quit, and wait for this process to end.
    pub fn end(&mut self) {
        if let Some(mut out) = self.out.take() {
            // It may be gone already, as after a `quit`.
            let _ = writeln!(out, r#"{{"quit":{{}}}}"#);
        }
        assert!(self.ended().success(), "{}", self.heard);
    }

    pub fn ended(&mut self) -> std::process::ExitStatus {
        soon("end of the exarchate", || self.child.try_wait().unwrap())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        for child in std::iter::once(&mut self.child).chain(&mut self.holders) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Read stderr from a refused launch while keeping the starter connected.
pub fn refused(mut command: Command) -> String {
    let mut child = piped(command.stderr(Stdio::piped()));
    let starter = child.stdin.take();
    let status = soon("refusal", || child.try_wait().unwrap());
    drop(starter);
    let mut told = String::new();
    child.stderr.unwrap().read_to_string(&mut told).unwrap();
    assert!(!status.success(), "{told}");
    assert!(!told.starts_with("exarch: "), "{told}");
    told
}
