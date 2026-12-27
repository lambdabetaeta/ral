//! `exarch-gui --serve`, the test being its window.
#![cfg(target_os = "linux")]
#![allow(clippy::disallowed_methods, reason = "test code")]

#[allow(dead_code)]
mod harness;
#[allow(dead_code)]
#[path = "../../exarch/tests/integration/model.rs"]
mod model;

use harness::{Home, KEY, Stream, hello, refused, scripted};
use model::soon;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

const APP: &str = env!("CARGO_BIN_EXE_exarch-gui");
const FLAGS: [&str; 4] = [
    "--serve",
    "--provider=fake",
    "--model=scripted",
    "--base=reasonable",
];

fn serve(home: &Home, more: &[String]) -> Command {
    let mut command = home.command(APP, &FLAGS);
    command.args(more);
    command
}

fn folder(path: &Path, mode: &str) -> String {
    format!("--folder={}{mode}", path.display())
}

fn write(into: &Path) -> String {
    format!("echo hi > '{}/x'", into.display())
}

fn log(run: &Path) -> String {
    std::fs::read_to_string(run.join("record.jsonl")).unwrap()
}

/// The folders of the log's first briefing, each with whether it is read-only.
fn briefed(log: &str) -> Vec<(String, bool)> {
    fn folders(value: &Value) -> Option<&Vec<Value>> {
        match value {
            Value::Object(map) => (map.get("briefed"))
                .and_then(|brief| brief["folders"].as_array())
                .or_else(|| map.values().find_map(folders)),
            Value::Array(items) => items.iter().find_map(folders),
            _ => None,
        }
    }
    let mut lines = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let first = lines.find_map(|line| folders(&line).cloned()).unwrap();
    (first.iter())
        .map(|folder| {
            let path = folder["folder"].as_str().unwrap().to_owned();
            (path, folder["read_only"].as_bool().unwrap())
        })
        .collect()
}

fn at(path: &Path, read_only: bool) -> (String, bool) {
    (path.display().to_string(), read_only)
}

#[test]
fn an_apps_exarchate_without_a_folder_answers_and_ends_when_told_to_quit() {
    let home = Home::new();
    let (_model, _tell) = scripted(&home);
    for turn in 1..=2 {
        let mut founder = Stream::open(serve(&home, &[]));
        let run = founder.greeted();
        founder.post("marmalade");
        founder.until("parsnip");
        founder.end();
        let project = run.parent().unwrap().file_name().unwrap().to_str().unwrap();
        assert!(project.contains("no-folder"), "{project}");
        assert!(!log(&run).contains("\"sandboxed\""), "{}", log(&run));
        assert_eq!(home.runs("exarch").len(), turn);
    }
}

#[test]
fn an_apps_exarchate_keeps_to_its_folders_also_when_resumed() {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let (open, shut) = (home.dir("open"), home.dir("shut"));
    let mut founder = Stream::open(serve(&home, &[folder(&open, "/"), folder(&shut, ":ro")]));
    let run = founder.greeted();
    // A resumed one's stream tells the log again, so each turn has words of its own.
    let tries = |founder: &mut Stream, [wrote, tried]: [&str; 2]| {
        founder.run(&tell, &write(&open), wrote);
        assert!(open.join("x").exists(), "{}", founder.heard);
        std::fs::remove_file(open.join("x")).unwrap();
        founder.run(&tell, &write(&shut), tried);
        assert!(!shut.join("x").exists(), "{}", founder.heard);
    };
    tries(&mut founder, ["turnip", "quince"]);
    founder.end();
    assert_eq!(briefed(&log(&run)), [at(&open, false), at(&shut, true)]);

    let resume = format!("--resume={}", run.display());
    let mut founder = Stream::open(serve(&home, std::slice::from_ref(&resume)));
    assert_eq!(founder.greeted(), run);
    tries(&mut founder, ["damson", "medlar"]);
    founder.end();

    std::fs::remove_dir(&shut).unwrap();
    let told = refused(serve(&home, &[resume]));
    assert!(told.contains(&shut.display().to_string()), "{told}");
}

/// `log` as an older exarch left it, which recorded no profile.
fn without_profile(log: &str) -> String {
    let older = |line: &str| {
        let (_, commit) = line.split_once(r#","commit":"#).unwrap();
        let commit = commit.strip_suffix('}').unwrap();
        let commit = commit.replace(r#","profile":"read-only""#, "");
        let sum = &blake3::hash(commit.as_bytes()).to_hex()[..16];
        format!("{{\"sum\":\"{sum}\",\"commit\":{commit}}}\n")
    };
    log.lines().map(older).collect()
}

#[test]
fn an_apps_exarchate_is_restored_under_the_profile_that_it_had() {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let open = home.dir("open");
    let flags = ["--serve", "--provider=fake", "--model=scripted"];
    let app = |more: &str| {
        let mut command = home.command(APP, &flags);
        command.arg(more);
        command
    };
    let mut founding = app("--base=read-only");
    founding.arg(folder(&open, "/"));
    let mut founder = Stream::open(founding);
    let run = founder.greeted();
    founder.run(&tell, &write(&open), "turnip");
    founder.end();

    let resume = format!("--resume={}", run.display());
    let mut founder = Stream::open(app(&resume));
    founder.greeted();
    founder.run(&tell, &write(&open), "quince");
    founder.end();
    assert!(!open.join("x").exists(), "{}", founder.heard);
    let briefs = log(&run).matches(r#""profile":"read-only""#).count();
    assert_eq!(briefs, 2, "{}", log(&run));

    std::fs::write(run.join("record.jsonl"), without_profile(&log(&run))).unwrap();
    let told = refused(app(&resume));
    assert!(told.contains("did not record the permissions"), "{told}");
}

#[test]
fn a_folder_that_is_a_file_or_holds_another_or_a_restriction_is_refused_and_leaves_nothing() {
    let home = Home::new();
    let _model = scripted(&home);
    let (outer, inner) = (home.dir("outer"), home.dir("outer/inner"));
    let file = home.at("file");
    std::fs::write(&file, "").unwrap();
    for (folders, why) in [
        (vec![folder(&file, "/")], "file"),
        (vec![folder(&outer, "/"), folder(&inner, ":ro")], "outer"),
    ] {
        let told = refused(serve(&home, &folders));
        assert!(told.contains(why), "{told}");
    }
    let rules = home.at("rules.ral");
    std::fs::write(&rules, "return [allow: [write: []]]\n").unwrap();
    let told = refused(serve(&home, &[format!("--restrict={}", rules.display())]));
    assert!(told.contains("no --restrict"), "{told}");
    assert_eq!(home.runs("exarch"), Vec::<PathBuf>::new());
}

#[test]
fn a_folder_shared_and_taken_back_over_the_stream_is_written_only_in_between() {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let (first, later) = (home.dir("first"), home.dir("later"));
    let mut founder = Stream::open(serve(&home, &[folder(&first, "/")]));
    let run = founder.greeted();
    founder.act(&format!(
        r#"{{"folder":{{"share":{{"folder":"{}","read_only":false}}}}}}"#,
        later.display()
    ));
    founder.until(r#""outcome":{"shared":1}"#);
    founder.run(&tell, &write(&later), "turnip");
    assert!(later.join("x").exists(), "{}", founder.heard);
    std::fs::remove_file(later.join("x")).unwrap();
    founder.act(r#"{"folder":{"withdraw":{"folder":1,"survivors":"stop"}}}"#);
    founder.until(r#""outcome":{"withdrawn":1}"#);
    founder.run(&tell, &write(&later), "quince");
    assert!(!later.join("x").exists(), "{}", founder.heard);
    founder.end();
    for outcome in [r#""outcome":{"shared":1}"#, r#""outcome":{"withdrawn":1}"#] {
        assert!(log(&run).contains(outcome), "{}", log(&run));
    }
}

#[test]
fn a_folder_whose_name_ends_in_ro_is_shared_as_the_flag_says_and_its_sibling_is_not() {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let (odd, sibling) = (home.dir("x:ro"), home.dir("x"));
    for (mode, read_only) in [("/", false), (":ro", true)] {
        let mut founder = Stream::open(serve(&home, &[folder(&odd, mode)]));
        let run = founder.greeted();
        founder.run(&tell, &write(&odd), "turnip");
        assert_eq!(odd.join("x").exists(), !read_only, "{}", founder.heard);
        let _ = std::fs::remove_file(odd.join("x"));
        founder.run(&tell, &write(&sibling), "quince");
        assert!(!sibling.join("x").exists(), "{}", founder.heard);
        founder.end();
        assert_eq!(briefed(&log(&run)), [at(&odd, read_only)]);
    }
}

#[test]
fn no_key_is_in_an_apps_stream_run_folder_or_agents_environment() {
    let home = Home::new();
    let (model, tell) = scripted(&home);
    let mut founder = Stream::open(serve(&home, &[]));
    let run = founder.greeted();
    founder.run(&tell, "echo !{str !{env}}", "turnip");
    founder.end();
    let heard = model.heard();
    assert!(heard.contains("XDG_STATE_HOME"), "{heard}");
    assert!(!heard.contains(KEY), "{heard}");
    assert!(!founder.heard.contains(KEY));
    for file in files(&run) {
        let held = std::fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&held).contains(KEY),
            "{}",
            file.display()
        );
    }
}

fn files(of: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(of).unwrap().map(Result::unwrap);
    entries
        .flat_map(|entry| match entry.file_type().unwrap() {
            kind if kind.is_dir() => files(&entry.path()),
            kind if kind.is_file() => vec![entry.path()],
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn an_apps_founder_that_goes_before_the_greeting_stops_the_founding() {
    let home = Home::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let source = format!(
        "return [fake: [endpoint: 'http://127.0.0.1:{port}/v1/', protocol: 'completions']]\n"
    );
    std::fs::write(home.dir(".config/exarch").join("config.ral"), source).unwrap();
    // Without `--provider` the model is looked for in the listings, which this one holds back.
    let mut founder = Stream::open(home.command(APP, &["--serve", "--model=scripted"]));
    let (asked, asking) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let listing = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = BufReader::new(&stream).lines();
        while request.next().is_some_and(|line| !line.unwrap().is_empty()) {}
        asked.send(()).unwrap();
        released.recv().unwrap();
        let models = r#"{"object":"list","data":[{"id":"scripted","object":"model"}]}"#;
        // The asker may be gone.
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{models}",
            models.len()
        );
    });
    asking.recv_timeout(Duration::from_secs(30)).unwrap();
    founder.out = None;
    std::thread::sleep(Duration::from_millis(500));
    release.send(()).unwrap();
    listing.join().unwrap();
    assert!(!founder.ended().success());
    assert_eq!(home.runs("exarch"), Vec::<PathBuf>::new());
}

/// Each live process's id and parent.
fn processes() -> Vec<(u32, u32)> {
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    entries
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let state = fields.next()?;
            let parent = fields.next()?.parse().ok()?;
            (state != "Z").then_some((pid, parent))
        })
        .collect()
}

fn descendants(of: u32) -> Vec<u32> {
    let children = processes().into_iter().filter(|&(_, parent)| parent == of);
    children
        .flat_map(|(pid, _)| std::iter::once(pid).chain(descendants(pid)))
        .collect()
}

/// A program that writes to `into/tick` for a minute at most, known by its `mark`. Whatever still
/// bears the mark is killed with it.
struct Writer {
    mark: String,
    tick: PathBuf,
}

impl Writer {
    fn new(home: &Home, into: &Path) -> Self {
        let name = home.path().file_name().unwrap().to_str().unwrap();
        Self {
            mark: format!("mark-{}", name.trim_start_matches('.')),
            tick: into.join("tick"),
        }
    }

    fn command(&self, before: &str) -> String {
        format!(
            "{before}sh -c #'i=0; while [ $i -lt 600 ]; do echo x >> \"{}\"; sleep 0.1; \
             i=$((i+1)); done'# '{}'",
            self.tick.display(),
            self.mark
        )
    }

    fn marked(&self) -> Vec<u32> {
        let bears = |pid: &u32| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| String::from_utf8_lossy(&line).contains(&self.mark))
        };
        processes()
            .into_iter()
            .map(|(pid, _)| pid)
            .filter(bears)
            .collect()
    }

    fn size(&self) -> u64 {
        std::fs::metadata(&self.tick).map_or(0, |held| held.len())
    }

    fn writing(&self) {
        soon("writing", || (self.size() > 4).then_some(()));
    }

    fn still(&self) -> bool {
        let before = self.size();
        std::thread::sleep(Duration::from_secs(1));
        self.size() == before
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        for pid in self.marked() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

#[test]
fn an_app_that_is_killed_leaves_its_exarchate_at_work_until_another_window_ends_it() {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let open = home.dir("open");
    let writer = Writer::new(&home, &open);
    let mut founder = Stream::held(serve(&home, &[folder(&open, "/")]));
    let run = founder.greeted();
    tell.send(writer.command("")).unwrap();
    founder.post("marmalade");
    writer.writing();
    let started = descendants(founder.child.id());
    assert!(!started.is_empty() && !writer.marked().is_empty());
    for holder in &mut founder.holders {
        holder.kill().unwrap();
    }
    let name = run.file_name().unwrap().to_str().unwrap();
    let socket = home.at(".local/state/exarch/windows");
    let mut window = UnixStream::connect(socket.join(format!("{name}.sock"))).unwrap();
    (window.set_read_timeout(Some(Duration::from_secs(30)))).unwrap();
    let mut heard = BufReader::new(window.try_clone().unwrap()).lines();
    let mut until = |word: &str| heard.any(|line| line.unwrap().contains(word));
    writeln!(window, "{}", hello()).unwrap();
    assert!(until(r#"{"greeting""#) && until("marmalade"));
    assert!(!writer.still(), "it goes on");
    writeln!(window, r#"{{"quit":{{}}}}"#).unwrap();
    assert!(until(r#"{"over""#));
    assert!(founder.ended().success());
    soon("end of all that it started", || {
        let alive = processes();
        let gone = !alive.iter().any(|(pid, _)| started.contains(pid));
        (gone && writer.marked().is_empty()).then_some(())
    });
    assert!(writer.still());
}

#[test]
fn an_app_that_goes_leaves_an_exarchate_at_rest_that_ends_by_itself_if_anything_was_said() {
    let home = Home::new();
    let (_model, _tell) = scripted(&home);
    let begin = |idle: &str| {
        let mut founder = Stream::open(serve(&home, &[format!("--exarchate-idle={idle}")]));
        let run = founder.greeted();
        (founder, run)
    };
    let (mut unsaid, nothing) = begin("never");
    unsaid.out = None;
    assert!(unsaid.ended().success());
    assert!(!nothing.exists());

    let (mut stays, _) = begin("never");
    let (mut founder, run) = begin("1s");
    for stream in [&mut stays, &mut founder] {
        stream.post("marmalade");
        stream.until("job_settled");
        stream.out = None;
    }
    assert!(founder.ended().success());
    assert!(log(&run).contains("parsnip"));
    assert!(stays.child.try_wait().unwrap().is_none());
}

/// Quit while `writer` runs, started by `before`; whether nothing is written after `over`.
fn quit_stops(base: &str, before: &str, background: bool) -> bool {
    let home = Home::new();
    let (_model, tell) = scripted(&home);
    let open = home.dir("open");
    let writer = Writer::new(&home, &open);
    let flags = ["--serve", "--provider=fake", "--model=scripted"];
    let mut command = home.command(APP, &flags);
    command
        .arg(format!("--base={base}"))
        .arg(folder(&open, "/"));
    let mut founder = Stream::open(command);
    founder.greeted();
    if background {
        let work = format!("let w = spawn 'writes' {{ {} }}", writer.command(before));
        founder.run(&tell, &work, "turnip");
    } else {
        tell.send(writer.command(before)).unwrap();
        founder.post("marmalade");
    }
    writer.writing();
    founder.send(r#"{"quit":{}}"#);
    founder.until(r#"{"over""#);
    let still = writer.still();
    founder.end();
    still
}

#[test]
fn after_over_nothing_that_the_agent_started_writes_to_a_shared_folder() {
    for base in ["reasonable", "dangerous"] {
        for background in [false, true] {
            assert!(
                quit_stops(base, "", background),
                "{base}, background: {background}"
            );
        }
    }
}

/// Under `dangerous` no sandbox ends such a program, so nothing is asserted of it there.
#[test]
fn a_program_in_a_session_of_its_own_is_stopped_by_over_under_reasonable() {
    for background in [false, true] {
        assert!(
            quit_stops("reasonable", "setsid -w ", background),
            "background: {background}"
        );
    }
}
