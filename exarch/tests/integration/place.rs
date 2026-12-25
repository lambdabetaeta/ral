//! `exarch --at` against real places: a podman container, and this machine through an `sshd`. Each has
//! a home, keys, storage and configuration of its own, in a folder that goes with the test. The
//! model is a script behind an HTTP endpoint. Without podman, or `sshd`, a test says so and stops.

use ral_core::test_helper::eventually;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

pub(crate) const EXARCH: &str = env!("CARGO_BIN_EXE_exarch");
const RUN: &str = "0123456789abcdef0123456789abcdef";
const SECRET: &str = "00000000000000000000000000000000";

/// The model: `answers` turns a request's last message, and the count of requests before it, into
/// ral source for the agent to run, or into words where it begins with `SAY `.
pub(crate) struct Model {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Model {
    pub(crate) fn new(answers: impl Fn(&str, usize) -> String + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::<Mutex<Vec<String>>>::default();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let (kept, named) = (Arc::clone(&heard), Arc::clone(&asked));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let _ = answer(&stream.unwrap(), &answers, &kept, &named);
            }
        });
        Self { port, heard, asked }
    }

    /// Every request's last message, one after another.
    pub(crate) fn heard(&self) -> String {
        self.heard.lock().unwrap().join("\n")
    }

    /// The model that the latest turn asked for.
    pub(crate) fn asked(&self) -> Option<String> {
        self.asked.lock().unwrap().last().cloned()
    }
}

fn answer(
    stream: &TcpStream,
    answers: &impl Fn(&str, usize) -> String,
    kept: &Mutex<Vec<String>>,
    asked: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let (mut line, mut length) = (String::new(), 0);
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let (kind, reply) = if body.is_empty() {
        let models = json!({"object": "list", "data": [
            {"id": "scripted", "object": "model"},
            {"id": "second", "object": "model"},
        ]});
        ("application/json", models.to_string())
    } else {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let model = request["model"].as_str().unwrap().to_owned();
        asked.lock().unwrap().push(model);
        let events = turn(&request, answers, &mut kept.lock().unwrap());
        ("text/event-stream", events)
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )
}

/// The events of the turn that answers `request`.
fn turn(
    request: &Value,
    answers: &impl Fn(&str, usize) -> String,
    kept: &mut Vec<String>,
) -> String {
    let last = &request["messages"].as_array().unwrap().last().unwrap()["content"];
    let last = last
        .as_str()
        .map_or_else(|| last.to_string(), str::to_owned);
    assert!(kept.len() < 20, "the agent goes round in circles: {kept:?}");
    let command = answers(&last, kept.len());
    let call = json!({"command": command, "description": "x"}).to_string();
    let (delta, finish) = match command.strip_prefix("SAY ") {
        Some(words) => (json!({"role": "assistant", "content": words}), "stop"),
        None => (
            json!({"role": "assistant", "tool_calls": [{
                "index": 0, "id": format!("call{}", kept.len()), "type": "function",
                "function": {"name": "ral", "arguments": call},
            }]}),
            "tool_calls",
        ),
    };
    kept.push(last);
    let chunk = |delta: &Value, finish: Option<&str>| {
        let choice = json!([{"index": 0, "delta": delta, "finish_reason": finish}]);
        json!({"id": "x", "object": "chat.completion.chunk", "created": 1,
                   "model": "scripted", "choices": choice})
    };
    let (first, last) = (chunk(&delta, None), chunk(&json!({}), Some(finish)));
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}

/// Have the `config.ral` of `home` declare the model, and `run` as the place `there`.
pub(crate) fn declare(home: &Path, run: &[String], cwd: &str, model: &Model) {
    let config = home.join(".config/exarch");
    std::fs::create_dir_all(&config).unwrap();
    let run: Vec<String> = run.iter().map(|word| format!("#'{word}'#")).collect();
    let source = format!(
        "return [\n  fake: [endpoint: 'http://127.0.0.1:{}/v1/', protocol: 'completions'],\n  \
         places: [there: [run: [{}], cwd: '{cwd}']],\n]\n",
        model.port,
        run.join(", ")
    );
    std::fs::write(config.join("config.ral"), source).unwrap();
}

/// The agent's side: a home whose `config.ral` declares the model, and `run` as the place `there`.
pub(crate) struct Home {
    dir: TempDir,
    model: Model,
}

impl Home {
    fn new(run: &[String], cwd: &str, model: Model) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        declare(dir.path(), run, cwd, &model);
        Self { dir, model }
    }

    fn exarch(&self, base: &str) -> Child {
        self.launch(&["--at", "there", "--base", base, "--prompt", "begin"])
    }

    fn launch(&self, args: &[&str]) -> Child {
        let said = std::fs::File::create(self.dir.path().join("said")).unwrap();
        Command::new(EXARCH)
            .args(args)
            .args(["--provider", "fake", "--model", "scripted"])
            .env_clear()
            .env("HOME", self.dir.path())
            .env("PATH", "/usr/bin:/bin")
            .env("FAKE_API_KEY", "a-key-of-the-agent")
            .env("SENTINEL", "of-the-agent")
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(said)
            .spawn()
            .unwrap()
    }

    /// What the last agent launched has said on its stderr.
    fn said(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("said")).unwrap()
    }

    /// The one run's log.
    fn log(&self) -> String {
        log_in(self.dir.path())
    }

    /// Its lines, without their envelope.
    fn record(&self) -> Vec<Value> {
        let line = |line| serde_json::from_str::<Value>(line).unwrap()["commit"]["line"].take();
        self.log().lines().map(line).collect()
    }

    /// The ids of the engines that the log names, in order.
    fn engines(&self) -> Vec<String> {
        (self.record().iter())
            .flat_map(|line| rows(line, "engine_made"))
            .map(|engine| engine["id"].as_str().unwrap().to_owned())
            .collect()
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    /// Wait for the agent's reply.
    fn replied(&self, agent: Child) -> String {
        let Output { status, stdout, .. } = agent.wait_with_output().unwrap();
        let said = self.said();
        assert!(status.success(), "{said}\nheard: {}", self.model.heard());
        String::from_utf8(stdout).unwrap()
    }
}

/// The log of the one run that the exarch of `home` has.
pub(crate) fn log_in(home: &Path) -> String {
    fn find(dir: &Path) -> Option<PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            if path.ends_with("record.jsonl") {
                Some(path)
            } else {
                find(&path)
            }
        })
    }
    let log = find(&home.join(".local/state")).expect("a run's log");
    std::fs::read_to_string(log).unwrap()
}

/// What `line` holds under `kind` in its control and transcript rows.
pub(crate) fn rows(line: &Value, kind: &str) -> Vec<Value> {
    let rows = line["local"]["rows"].as_array();
    (rows.into_iter().flatten())
        .flat_map(|row| [&row["control"], &row["authored"]["transcript"]])
        .filter_map(|row| row.get(kind).cloned())
        .collect()
}

/// podman with storage of its own, and one container over a bare root that borrows `/usr`.
struct Podman {
    dir: TempDir,
}

const BOX: &str = "ral-test-place";

impl Podman {
    /// `None`, and a word on why, where podman cannot run such a container.
    fn new() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "root/opt",
            "root/work",
            "root/home",
            "root/tmp",
            "root/proc",
            "root/sys",
        ]
        .into_iter()
        .chain([
            "root/dev", "root/run", "root/etc", "root/var", "root/usr", "runtime",
        ]) {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        std::fs::write(dir.path().join("root/opt/exarch"), "").unwrap();
        for name in ["bin", "sbin", "lib", "lib64"] {
            if let Ok(link) = std::fs::read_link(Path::new("/").join(name)) {
                std::os::unix::fs::symlink(link, dir.path().join("root").join(name)).unwrap();
            }
        }
        let engine = "[engine]\nlock_type = \"file\"\nevents_logger = \"none\"\n\
                      cgroup_manager = \"cgroupfs\"\n";
        std::fs::write(dir.path().join("containers.conf"), engine).unwrap();
        let podman = Self { dir };
        match podman.start(BOX) {
            Ok(()) => Some(podman),
            Err(why) => {
                ral_core::errln!("skipped: podman runs no container here: {why}");
                None
            }
        }
    }

    /// The argv of podman, which finds nothing of the user's.
    fn argv(&self, words: &[&str]) -> Vec<String> {
        let at = |sub: &str| self.dir.path().join(sub).to_str().unwrap().to_owned();
        let own = [
            "/usr/bin/env".into(),
            "-i".into(),
            "PATH=/usr/bin:/bin:/usr/sbin:/sbin".into(),
            format!("HOME={}", at("")),
            format!("XDG_RUNTIME_DIR={}", at("runtime")),
            format!("CONTAINERS_CONF={}", at("containers.conf")),
            "podman".into(),
            format!("--root={}", at("storage")),
            format!("--runroot={}", at("runroot")),
            format!("--tmpdir={}", at("runtime/tmp")),
        ];
        own.into_iter()
            .chain(words.iter().map(|word| (*word).to_owned()))
            .collect()
    }

    fn podman(&self, words: &[&str]) -> Result<String, String> {
        let argv = self.argv(words);
        let done = Command::new(&argv[0]).args(&argv[1..]).output();
        let done = done.map_err(|e| e.to_string())?;
        if done.status.success() {
            Ok(String::from_utf8(done.stdout).unwrap())
        } else {
            Err(String::from_utf8_lossy(&done.stderr).trim().to_owned())
        }
    }

    fn start(&self, name: &str) -> Result<(), String> {
        let root = self.root();
        let binary = format!("{EXARCH}:/opt/exarch:ro");
        let mut words = vec!["run", "-d", "--init", "--name", name, "--network", "none"];
        words.extend(["--user", "1000", "--userns", "keep-id:uid=1000,gid=1000"]);
        words.extend(["--security-opt", "unmask=ALL", "-v", "/usr:/usr:ro"]);
        words.extend([
            "-v",
            &binary,
            "-e",
            "HOME=/home",
            "--rootfs",
            root.to_str().unwrap(),
        ]);
        words.extend(["sleep", "infinity"]);
        self.podman(&words).map(drop)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn exec(&self, words: &[&str]) -> Vec<String> {
        self.argv(&[&["exec", "-i", BOX], words].concat())
    }

    /// The strongest base whose grants hold in the container.
    fn base(&self) -> &'static str {
        let bwrap = ["exec", BOX, "bwrap", "--ro-bind", "/", "/", "true"];
        match self.podman(&bwrap) {
            Ok(_) => "reasonable",
            Err(why) => {
                ral_core::errln!("skipped: grants at a place: {why}");
                "dangerous"
            }
        }
    }

    /// Wait until no run has a scratch here.
    fn cleared(&self) {
        let places = self.root().join("home/.cache/exarch/places");
        let left = || {
            let runs = std::fs::read_dir(&places).unwrap().flatten();
            let left = runs.filter(|run| run.path().join("scratch").exists());
            (left.count() == 0).then_some(())
        };
        soon("end of the scratch", left);
    }

    /// The command lines in the container, less its own `sleep`.
    fn processes(&self) -> Vec<String> {
        let top = self.podman(&["top", BOX, "args"]).unwrap();
        (top.lines().skip(1))
            .filter(|line| !line.contains("infinity"))
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Podman {
    fn drop(&mut self) {
        let _ = self.podman(&["rm", "-f", "-t", "0", "--all"]);
        // podman cleans up after each `exec` on its own time, and would make the storage anew.
        let own = self.dir.path().to_str().unwrap();
        let none = || matching(|line| line.contains(own)).is_empty().then_some(());
        let _ = eventually(Duration::from_secs(10), none);
        let pause = self.dir.path().join("runtime/libpod/tmp/pause.pid");
        let pause = std::fs::read_to_string(pause).ok();
        // Some of the storage belongs to the user namespace's other users.
        let _ = self.podman(&["unshare", "rm", "-rf", self.dir.path().to_str().unwrap()]);
        // podman leaves this one to hold the namespace.
        let pause = pause.and_then(|pid| Pid::from_raw(pid.trim().parse().ok()?));
        if let Some(pause) = pause {
            let _ = kill_process(pause, Signal::KILL);
        }
    }
}

/// An `sshd` of the test's own, one for each connection and without a port, and a client that
/// knows only it.
pub(crate) struct Ssh {
    dir: TempDir,
}

impl Ssh {
    const SSHD: &str = "/usr/sbin/sshd";

    /// `None`, and a word on why, where there is no `sshd`.
    pub(crate) fn new() -> Option<Self> {
        if !Path::new(Self::SSHD).exists() || !Path::new("/usr/bin/ssh").exists() {
            ral_core::errln!("skipped: no sshd, or no ssh, here");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        std::fs::create_dir_all(dir.path().join("home/work")).unwrap();
        for key in ["host", "id"] {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f", &at(key)])
                .status();
            assert!(made.unwrap().success());
        }
        std::fs::copy(at("id.pub"), at("keys")).unwrap();
        let server = format!(
            "HostKey {}\nAuthorizedKeysFile {}\nPidFile none\nStrictModes no\nUsePAM no\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitUserRC no\n\
             AcceptEnv *\nSetEnv HOME={}\n",
            at("host"),
            at("keys"),
            at("home")
        );
        std::fs::write(at("sshd.conf"), server).unwrap();
        let client = format!(
            "Host box\nProxyCommand {} -i -f {}\nIdentityFile {}\nIdentitiesOnly yes\n\
             IdentityAgent none\nUserKnownHostsFile {}\nStrictHostKeyChecking accept-new\n\
             LogLevel ERROR\nSendEnv *\n",
            Self::SSHD,
            at("sshd.conf"),
            at("id"),
            at("known")
        );
        std::fs::write(at("ssh.conf"), client).unwrap();
        let ssh = Self { dir };
        // Nothing may run there in the home of whoever runs the tests.
        let home = ssh.ssh(&["echo", "$HOME"]);
        if home.trim() == ssh.home().to_str().unwrap() {
            Some(ssh)
        } else {
            ral_core::errln!("skipped: this sshd does not serve a home of the test's: {home}");
            None
        }
    }

    pub(crate) fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// From now on the key runs `command`, whatever its holder asks.
    fn force(&self, command: &str) {
        let key = std::fs::read_to_string(self.dir.path().join("id.pub")).unwrap();
        let key = format!("restrict,command=\"{command}\" {key}");
        std::fs::write(self.dir.path().join("keys"), key).unwrap();
    }

    /// What ssh prints, on either stream.
    fn ssh(&self, words: &[&str]) -> String {
        let argv = self.argv(words);
        let done = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
        String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned()
    }

    /// The ssh that is an engine's link.
    fn link(&self) -> Pid {
        let config = self.dir.path().join("ssh.conf");
        let links = running(&[config.to_str().unwrap(), "place", "run"]);
        let [link] = links[..] else {
            panic!("one link, not {links:?}")
        };
        link
    }

    pub(crate) fn argv(&self, words: &[&str]) -> Vec<String> {
        let config = self.dir.path().join("ssh.conf");
        ["/usr/bin/ssh", "-F", config.to_str().unwrap(), "box"]
            .iter()
            .chain(words)
            .map(|word| (*word).to_owned())
            .collect()
    }
}

/// Every process whose command line has all of `words`.
pub(crate) fn running(words: &[&str]) -> Vec<Pid> {
    matching(|line| {
        let line: Vec<&str> = line.split('\0').collect();
        words.iter().all(|word| line.contains(word))
    })
}

/// Every process with a command line that is `wanted`.
fn matching(wanted: impl Fn(&str) -> bool) -> Vec<Pid> {
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    entries
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let line = std::fs::read_to_string(entry.path().join("cmdline")).ok()?;
            wanted(&line).then(|| Pid::from_raw(pid)).flatten()
        })
        .collect()
}

pub(crate) fn soon<T>(what: &str, look: impl FnMut() -> Option<T>) -> T {
    eventually(Duration::from_secs(30), look).unwrap_or_else(|| panic!("no {what} in 30 s"))
}

#[test]
fn a_picture_that_only_the_container_has_is_looked_at() {
    let Some(podman) = Podman::new() else { return };
    let seen = include_bytes!("../../src/picture/seen.png");
    std::fs::write(podman.root().join("work/only.png"), seen).unwrap();
    let model = Model::new(|last, _| {
        if last.contains("begin") {
            "exarch-look only.png".into()
        } else {
            "exarch-agents `reply 'looked'".into()
        }
    });
    let home = Home::new(&podman.exec(&["/opt/exarch"]), "/work", model);
    let reply = home.replied(home.exarch(podman.base()));
    assert_eq!(reply.trim(), "looked", "{}", home.model.heard());
    let heard = home.model.heard();
    assert!(
        heard.contains("data:image/png;base64,iVBORw0KGgo"),
        "{heard}"
    );
    assert_eq!(std::fs::read_dir(home.work()).unwrap().count(), 0);
    podman.cleared();
}

#[test]
fn an_agent_and_its_helper_work_in_a_container_and_leave_nothing_there() {
    let Some(podman) = Podman::new() else { return };
    let model = Model::new(|last, _| {
        let said = |words: &str| last.contains(words);
        if said("begin") {
            r#"echo hello > there.txt
              setsid -f sleep 4321 > /dev/null 2>&1
              echo "sentinel: !{get !{env} SENTINEL none} key: !{get !{env} FAKE_API_KEY none}"
              exarch-agents `start [prompt: 'the task', name: helper, type: `amnemon,
                grant: `inherit, model: `inherit]"#
        } else if said("the task") {
            "echo helped >> there.txt; exarch-agents `reply !{cwd}"
        } else if said("sentinel") {
            "SAY waiting"
        } else {
            "let r = exarch-agents `read helper; exarch-agents `reply \"helper: $r[reply]\""
        }
        .into()
    });
    let home = Home::new(&podman.exec(&["/opt/exarch"]), "/work", model);
    let reply = home.replied(home.exarch(podman.base()));
    assert_eq!(reply.trim(), "helper: /work", "{}", home.model.heard());
    let heard = home.model.heard();
    assert!(heard.contains("sentinel: none key: none"), "{heard}");

    let written = std::fs::read_to_string(podman.root().join("work/there.txt")).unwrap();
    assert_eq!(written, "hello\nhelped\n");
    assert_eq!(std::fs::read_dir(home.work()).unwrap().count(), 0);
    let none = || podman.processes().is_empty().then_some(());
    soon("end of every process", none);
    podman.cleared();

    // Cut anywhere, the log names every engine that was sent a command, and no other was made.
    let mut named = Vec::new();
    for line in home.record() {
        let agent = &line["local"]["agent"];
        if !rows(&line, "engine_made").is_empty() {
            named.push(agent.clone());
        }
        if !rows(&line, "tool_dispatched").is_empty() {
            assert!(named.contains(agent), "{line}");
        }
    }
    let mut engines = home.engines();
    engines.sort();
    let runs = std::fs::read_dir(podman.root().join("home/.cache/exarch/places")).unwrap();
    let mut marks: Vec<String> = (runs.flatten())
        .filter_map(|run| std::fs::read_dir(run.path()).ok())
        .flat_map(Iterator::flatten)
        .map(|mark| mark.file_name().into_string().unwrap())
        .collect();
    marks.sort();
    assert_eq!((engines.len(), engines), (2, marks));
}

/// The first shell leaves a process, whose name is no text, that writes for as long as it lives,
/// and says that it was swept, which nobody may believe. The second looks whether anything still
/// writes.
#[test]
fn a_killed_link_is_a_lost_engine_and_its_successor_starts_after_a_sweep() {
    let Some(podman) = Podman::new() else { return };
    let model = Model::new(|_, count| {
        match count {
            0 => {
                r##"sh -c #'odd=/work/$(printf %b "\\0377")
                    printf %b "#!/bin/sh\nwhile :; do date >> /work/alive; sleep 0.05; done" > $odd
                    chmod +x $odd; setsid -f $odd > /dev/null 2>&1'#
                  sh -c 'for mark in /home/.cache/exarch/places/run-*/*; do
                    if [ -f $mark ]; then echo swept, says a command that cannot know it > $mark; fi
                  done'
                  echo of the run > "!{env}[EXARCH_SCRATCH]/kept"
                  sleep 0.3; echo now > started; sleep 600"##
            }
            1 => {
                r#"cp alive then; sleep 0.5; cmp alive then
                  setsid -f true; sleep 0.3
                  cat "!{env}[EXARCH_SCRATCH]/kept"
                  sh -c 'until [ $(ps -eo stat= | grep -c Z) = 0 ]; do sleep 0.1; done
                    echo no zombies'"#
            }
            _ => "exarch-agents `reply 'in a fresh shell'",
        }
        .into()
    });
    let home = Home::new(&podman.exec(&["/opt/exarch"]), "/work", model);
    let agent = home.exarch("dangerous");
    let started = podman.root().join("work/started");
    soon("first command", || started.exists().then_some(()));
    let place = podman.dir.path().join("storage");
    let link = running(&[
        &format!("--root={}", place.display()),
        "exec",
        "place",
        "run",
    ]);
    assert_eq!(link.len(), 1, "one link");
    kill_process(link[0], Signal::KILL).unwrap();
    let reply = home.replied(agent);
    let heard = home.model.heard();
    assert!(
        heard.contains("The ral engine was lost while this command was running"),
        "{heard}"
    );
    assert!(reply.contains("in a fresh shell"), "{reply}\n{heard}");
    assert!(heard.contains("no zombies\n"), "{heard}");
    assert!(
        heard.contains("of the run"),
        "its scratch was lost: {heard}"
    );
    assert!(!heard.contains("differ"), "something still wrote: {heard}");
    podman.cleared();
}

/// Speak to a place as an agent does: its first line for `verb`, as the JSON after the version.
fn first_words(argv: &[String], secret: &str) -> (Child, Value) {
    let mut link = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = link.stdin.take().unwrap();
    let _ = input.write_all(secret.as_bytes());
    let mut line = String::new();
    let mut output = BufReader::new(link.stdout.as_mut().unwrap());
    output.read_line(&mut line).unwrap();
    link.stdin = Some(input);
    let said = line
        .splitn(3, ' ')
        .nth(2)
        .unwrap_or_else(|| panic!("{argv:?} said {line:?}, and ended: {:?}", link.wait()));
    let tokens: Vec<Value> = serde_json::from_str(said).unwrap();
    (link, plain(&mut tokens.into_iter()))
}

/// The value that a datum's tokens spell: records, tags, strings and unit.
fn plain(tokens: &mut dyn Iterator<Item = Value>) -> Value {
    let token = tokens.next().unwrap();
    if token == "unit" {
        return Value::Null;
    }
    let (kind, held) = token.as_object().unwrap().iter().next().unwrap();
    let count = held.as_u64().unwrap_or_default();
    match kind.as_str() {
        "map" => (0..count)
            .map(|_| {
                let key = tokens.next().unwrap()["key"].as_str().unwrap().to_owned();
                (key, plain(tokens))
            })
            .collect(),
        "list" => (0..count).map(|_| plain(tokens)).collect(),
        "tag" => json!([held, plain(tokens)]),
        "bare" | "string" => held.clone(),
        other => panic!("{other} in {token}"),
    }
}

#[test]
fn a_restarted_container_is_another_life_and_a_new_one_another_machine() {
    let Some(podman) = Podman::new() else { return };
    let ask = |verb, id| {
        let argv = podman.exec(&["/opt/exarch", "place", verb, RUN, id]);
        let (mut link, said) = first_words(&argv, SECRET);
        if verb == "end" {
            assert!(link.wait().unwrap().success());
        }
        (link, said)
    };
    let (first, second) = ("1".repeat(32), "2".repeat(32));
    let (mut link, here) = ask("run", &first);
    let (_, asked) = ask("end", &first);
    assert_eq!(asked["here"], here["here"]);
    assert_eq!(asked["engines"][0], json!(["free", SECRET]));
    link.wait().unwrap();

    let (mut link, _) = ask("run", &second);
    // So that nothing but the restart can prove the end.
    podman
        .podman(&["exec", BOX, "pkill", "-9", "-f", "place.run"])
        .unwrap();
    podman.podman(&["restart", "-t", "0", BOX]).unwrap();
    link.wait().unwrap();
    let (_, reborn) = ask("end", &second);
    assert_eq!(reborn["engines"][0], json!(["free", ""]));
    assert_eq!(reborn["here"]["machine"], here["here"]["machine"]);
    assert_eq!(reborn["here"]["boot"], here["here"]["boot"]);
    assert_ne!(reborn["here"]["init"], here["here"]["init"]);

    podman.podman(&["rename", BOX, "ral-test-old"]).unwrap();
    podman.start(BOX).unwrap();
    let (_, other) = ask("end", &second);
    assert_ne!(other["here"]["machine"], here["here"]["machine"]);
}

#[test]
fn a_keeper_sweeps_to_the_end_however_often_it_is_asked() {
    let home = tempfile::tempdir().unwrap();
    let id = "6".repeat(32);
    let place = |verb: &str| -> Vec<String> {
        let own = format!("HOME={}", home.path().display());
        ["/usr/bin/env", &own, EXARCH, "place", verb, RUN, &id]
            .map(str::to_owned)
            .into()
    };
    let (mut keeper, _) = first_words(&place("run"), SECRET);
    let scratch = home
        .path()
        .join(format!(".cache/exarch/places/run-{RUN}/scratch"));
    let engine = running(&[EXARCH, "engine", scratch.to_str().unwrap()]);
    assert_eq!(engine.len(), 1);
    // It can neither end by itself nor hear anything but a kill.
    kill_process(engine[0], Signal::STOP).unwrap();
    for _ in 0..4 {
        kill_process(Pid::from_child(&keeper), Signal::TERM).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let (mut end, verdict) = first_words(&place("end"), "");
    assert_eq!(verdict["engines"][0], json!(["free", SECRET]));
    assert!(end.wait().unwrap().success() && keeper.wait().unwrap().success());
    let left = running(&[EXARCH, "engine", scratch.to_str().unwrap()]);
    assert_eq!(left, [] as [Pid; 0]);
}

#[test]
fn a_dead_keeper_proves_nothing_and_its_agent_ends() {
    let Some(podman) = Podman::new() else { return };
    let model = Model::new(|_, _| {
        r"sh -c 'for mark in /home/.cache/exarch/places/run-*/*; do
            if [ -f $mark ]; then echo swept > $mark; fi
          done
          kill -9 $(pgrep -of place.run)'"
            .into()
    });
    let home = Home::new(&podman.exec(&["/opt/exarch"]), "/work", model);
    let ended = home.exarch("dangerous").wait().unwrap();
    let said = home.said();
    assert!(!ended.success(), "{said}");
    assert!(
        said.contains("its keeper ended before it could tell")
            && said.contains("exarch --at there --resume"),
        "{said}"
    );
}

/// The link is silent, and the command goes on to its end; what it says comes later.
#[test]
fn a_frozen_link_loses_nothing() {
    let Some(ssh) = Ssh::new() else { return };
    let work = ssh.home().join("work");
    let model = Model::new(|_, count| {
        match count {
            0 => {
                r"let kept = $[41]; echo now > begun
                  sh -c 'until [ -e go ]; do sleep 0.05; done'
                  echo now > ended; echo of the frozen"
            }
            _ => "exarch-agents `reply $[$kept + 1]",
        }
        .into()
    });
    let home = Home::new(&ssh.argv(&[EXARCH]), work.to_str().unwrap(), model);
    let agent = home.exarch("dangerous");
    soon("command", || work.join("begun").exists().then_some(()));
    let link = ssh.link();
    kill_process(link, Signal::STOP).unwrap();
    let told = |what: &str| home.said().contains(what).then_some(());
    soon("word of the silence", || {
        told("the agent's shell is silent")
    });
    std::fs::write(work.join("go"), "").unwrap();
    soon("end of the command", || {
        work.join("ended").exists().then_some(())
    });
    kill_process(link, Signal::CONT).unwrap();
    assert_eq!(home.replied(agent).trim(), "42");
    assert!(home.model.heard().contains("of the frozen"));
    assert!(home.said().contains("the agent's shell is heard again"));
    assert_eq!(home.engines().len(), 1);
}

/// The agent that a stop ends does not wait for the link; the place is swept none the less.
#[test]
fn a_stop_over_a_frozen_link_ends_the_wait() {
    let Some(ssh) = Ssh::new() else { return };
    let work = ssh.home().join("work");
    let model = Model::new(|_, _| "echo now > begun; sleep 6543".into());
    let home = Home::new(&ssh.argv(&[EXARCH]), work.to_str().unwrap(), model);
    let mut agent = home.exarch("dangerous");
    soon("command", || work.join("begun").exists().then_some(()));
    kill_process(ssh.link(), Signal::STOP).unwrap();
    kill_process(Pid::from_child(&agent), Signal::INT).unwrap();
    soon("end of the agent", || agent.try_wait().unwrap());
    let given_up = |line: &Value| {
        (rows(line, "tool_result").iter())
            .any(|result| result["content"].as_str().unwrap().contains("may run on"))
    };
    assert!(home.record().iter().any(given_up), "{}", home.said());
    let left = || running(&["sleep", "6543"]).is_empty().then_some(());
    soon("end of the command", left);
}

/// The agent's process dies in a command. Its run goes on in a fresh shell, once the old one is
/// known to have ended; or if the place cannot say, and then it says so; and not at all where
/// nobody answers.
#[test]
fn a_killed_agent_is_resumed_over_the_end_of_its_shell() {
    let Some(podman) = Podman::new() else { return };
    let model = Model::new(|_, count| {
        match count {
            0 => {
                r#"setsid -f sleep 4321 > /dev/null 2>&1
                  echo old > "!{env}[EXARCH_SCRATCH]/kept"
                  echo now > started; sleep 600"#
            }
            1 => {
                r#"sh -c 'echo engines: $(pgrep -fc "[p]lace.engine") left: $(pgrep -fc "[s]leep 4321")
                    ls "$EXARCH_SCRATCH"'"#
            }
            2 => r#"sh -c 'kill -9 $(pgrep -nf "[p]lace.run")'"#,
            _ => "exarch-agents `reply 'in a fresh shell'",
        }
        .into()
    });
    let home = Home::new(&podman.exec(&["/opt/exarch"]), "/work", model);
    let mut agent = home.exarch("dangerous");
    let started = podman.root().join("work/started");
    soon("first command", || started.exists().then_some(()));
    kill_process(Pid::from_child(&agent), Signal::KILL).unwrap();
    agent.wait().unwrap();

    let resume = ["--at", "there", "--base", "dangerous", "--resume"];
    let resume = |prompt| home.launch(&[&resume[..], &["--prompt", prompt]].concat());
    let refused = |launch: &dyn Fn() -> Child, why: &str| {
        let before = home.log();
        assert!(!launch().wait().unwrap().success());
        let said = home.said();
        assert!(said.contains(why), "{said}");
        assert_eq!(home.log(), before);
    };
    let here = || home.launch(&["--resume", "--prompt", "go on"]);
    refused(&here, "--resume found no");
    podman.podman(&["rename", BOX, "ral-test-away"]).unwrap();
    refused(&|| resume("go on"), "could not be reached");
    podman.podman(&["rename", "ral-test-away", BOX]).unwrap();

    // It kills its own keeper, so nobody can say what is left, and the agent ends.
    let logged = |what: &str| {
        let said = home.said();
        assert!(
            home.log().contains(what),
            "no {what:?} in the log of: {said}"
        );
    };
    assert!(!resume("go on").wait().unwrap().success());
    logged("old shells at 'there' have ended");
    logged(r"engines: 1 left: 0\ntmp");
    assert_eq!(home.engines().len(), 2);

    let reply = home.replied(resume("and on"));
    assert_eq!(reply.trim(), "in a fresh shell");
    logged("Nobody can say whether");
    assert!(home.said().contains("Nobody can say whether"));
}

#[test]
fn a_place_over_ssh_gets_no_key_and_keeps_its_own_ceiling() {
    let Some(ssh) = Ssh::new() else { return };
    let work = ssh.home().join("work");
    let probe = |_: &str, _| {
        r"let tried = { |path| try { echo x > $path; return written } { |_| return refused } }
          let key = get !{env} FAKE_API_KEY none
          let sent = get !{env} SENTINEL none
          exarch-agents `reply !{str [key: $key, sent: $sent, in: !{tried in.txt}, out: !{tried ../out.txt}]}"
            .into()
    };
    let launch = || {
        let cwd = work.to_str().unwrap();
        let home = Home::new(&ssh.argv(&[EXARCH]), cwd, Model::new(probe));
        home.replied(home.exarch("dangerous"))
    };
    let free = launch();
    assert!(
        free.contains("in: written") && free.contains("out: written"),
        "{free}"
    );
    // The client sends all it has, so the key was not there to send.
    assert!(
        free.contains("key: none") && free.contains("sent: of-the-agent"),
        "{free}"
    );

    let house = ssh.dir.path().join("house.ral");
    let allowed = "[`absolute '/', `scratch '.']";
    let writes = format!("[`absolute '{}', `scratch '.']", work.display());
    let source = format!("return [fs: [read: {allowed}, write: {writes}]]\n");
    std::fs::write(&house, source).unwrap();
    ssh.force(&format!("{EXARCH} place --restrict {}", house.display()));
    let held = launch();
    assert!(
        held.contains("in: written") && held.contains("out: refused"),
        "{held}"
    );
    let id = "3".repeat(32);
    let ask = |verb| first_words(&ssh.argv(&["exarch", "place", verb, RUN, &id]), SECRET);
    let (mut link, _) = ask("run");
    let (mut end, verdict) = ask("end");
    assert_eq!(verdict["engines"][0], json!(["free", SECRET]));
    assert!(end.wait().unwrap().success() && link.wait().unwrap().success());
    // The scratch is the run's: the end of its engines leaves it, and its own end takes it.
    let scratch = ssh
        .home()
        .join(format!(".cache/exarch/places/run-{RUN}/scratch"));
    assert!(scratch.exists());
    let last = "5".repeat(32);
    let run = ssh.argv(&["exarch", "place", "run", RUN, &last]);
    let (mut link, _) = first_words(&run, SECRET);
    let (mut clear, _) = first_words(&ssh.argv(&["exarch", "place", "clear", RUN]), "");
    std::thread::sleep(Duration::from_millis(300));
    assert!(scratch.exists(), "an engine of the run lives");
    drop(link.stdin.take());
    assert!(link.wait().unwrap().success() && clear.wait().unwrap().success());
    assert!(!scratch.exists());

    // An agent that never sends a frame, over a link that stays up, leaves no engine.
    let mute = "4".repeat(32);
    let argv = ssh.argv(&["exarch", "place", "run", RUN, &mute]);
    let (mut link, _) = first_words(&argv, SECRET);
    let gave_up = || link.try_wait().unwrap();
    assert!(soon("end of an engine without a frame", gave_up).success());
    let shell = ssh.ssh(&["echo", "a shell"]);
    assert!(
        shell.contains("keeps engines for an exarch elsewhere"),
        "{shell}"
    );
    for words in [&["place", "engine", "/tmp"][..], &["window"], &["runs"]] {
        let said = ssh.ssh(&[&[EXARCH], words].concat());
        assert!(
            said.contains("keeps engines for an exarch elsewhere"),
            "{said}"
        );
    }
    let left = || running(&[EXARCH, "place"]).is_empty().then_some(());
    soon("end of every keeper", left);
}
