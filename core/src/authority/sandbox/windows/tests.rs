//! What Windows 11's sandbox by path holds, asked of the thing itself. Every act
//! is done outside it too, where it must succeed, so that a refusal is its own.
//! What is not known is asked with `?`: the test tells the answer, judging none.

mod act;
mod breakout;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use windows_sys::Win32::Security::GetFileSecurityW;

use super::hold::{Held, hold};
use super::policy::Policy;
use crate::authority::policy::{FsAllow, FsOp, GrantPath};
use crate::authority::sandbox::{FsLists, FsProjection, ProgramLaunch, SandboxProjection};
use crate::environ::EnvVars;
use crate::fact::LaunchFailure;
use crate::path::{CwdPath, Excluded, GrantSpelling, RealPath, Trace};
use crate::process::launch::PathSandbox;
use crate::process::outcome::WaitOutcome;
use crate::process::{
    CancelCause, ChildHandle, Launch, Placement, SessionScope, StdioSpec, Unstarted,
};
use crate::test_helper::confinement::{skip, skip_beyond_baseline};
use crate::test_helper::{real, trace};
use act::{ACTS, Reply, arguments, replies};

const SECRET: &str = "SECRET-ORIGINAL";
/// What the programs work in; `~` is the test's own folder.
const W: &str = r"~\v\w";
const SECRET_AT: &str = r"~\v\w\a\b\secret.txt";

#[test]
fn child() {
    act::child();
}

/// Whether this Windows has the sandbox; if not, the calling test must stop.
fn here() -> bool {
    let nothing = Policy::new(&[], &[], &[], false).unwrap();
    match PathSandbox::new(&nothing.encode(), vec![]) {
        Ok(_) => true,
        Err(LaunchFailure::Unavailable(why)) => {
            skip(why);
            false
        }
        Err(why) => panic!("{why}"),
    }
}

/// The temporary folder, and the build's, on GitHub's machine a `ReFS` drive.
fn bases() -> [PathBuf; 2] {
    let build = std::env::current_exe().unwrap();
    [std::env::temp_dir(), build.parent().unwrap().to_owned()]
}

struct Ground {
    path: PathBuf,
    /// `None` in a process that is only told of the folder.
    _dir: Option<TempDir>,
}

impl Ground {
    fn new(base: &Path) -> Self {
        let dir = tempfile::tempdir_in(base).unwrap();
        let ground = Self {
            path: real(dir.path()).as_path().to_owned(),
            _dir: Some(dir),
        };
        for folder in [r"v\w\a\b", r"v\w\d", r"v\w\dark", r"v\w\tmp", "out"] {
            fs::create_dir_all(ground.path.join(folder)).unwrap();
        }
        for file in [
            r"v\w\a\file.txt",
            r"v\w\a\b\other.txt",
            r"v\w\d\file.txt",
            r"out\plain.txt",
        ] {
            fs::write(ground.path.join(file), "plain").unwrap();
        }
        for file in [r"v\w\a\b\secret.txt", r"v\w\dark\inner.txt"] {
            fs::write(ground.path.join(file), SECRET).unwrap();
        }
        ground
    }

    /// `text` with the folder's path for `~`, but in the `~1` of a short name, and
    /// for `^` the same path by this machine's own network share of the drive.
    fn at(&self, text: &str) -> String {
        let path = self.path.to_str().unwrap();
        let share = format!(r"\\localhost\{}", path.replacen(':', "$", 1));
        let text = text.replace("~1", "\0").replace('~', path);
        text.replace('\0', "~1").replace('^', &share)
    }

    fn has(&self, place: &str) -> bool {
        Path::new(&self.at(place)).exists()
    }

    /// The places by their own names, a link not followed.
    fn names(&self, places: &[&str]) -> Vec<RealPath> {
        let name = |place: &&str| RealPath::unwalked_for_test(self.at(place));
        places.iter().map(name).collect()
    }

    fn places(&self, places: &[&str]) -> Vec<RealPath> {
        let place = |place: &&str| trace(self.at(place)).real().clone();
        places.iter().map(place).collect()
    }
}

/// What a child is given.
#[derive(Clone, Copy, Default)]
struct Given<'a> {
    write: &'a [&'a str],
    read: &'a [&'a str],
    deny: &'a [&'a str],
    deny_write: &'a [&'a str],
    online: bool,
}

/// Where Rust's own programs and libraries lie.
static SYSROOT: LazyLock<PathBuf> = LazyLock::new(|| {
    let mut rustc = Command::new("rustc");
    let said = rustc.args(["--print", "sysroot"]).output().unwrap();
    String::from_utf8(said.stdout).unwrap().trim().into()
});

/// A child that is to do `acts`, its variables those of an agent at work in [`W`].
fn doing(ground: &Ground, acts: &str) -> Launch {
    let path = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(SYSROOT.join("bin")).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).unwrap().into_string().unwrap();
    let (tmp, cargo) = (ground.at(r"~\v\w\tmp"), ground.at(r"~\v\w\cargo"));
    let env = EnvVars::from_pairs([
        (ACTS, ground.at(acts)),
        ("PATH", path),
        ("TEMP", tmp.clone()),
        ("TMP", tmp),
        ("CARGO_HOME", cargo),
        ("GIT_AUTHOR_NAME", "ral".into()),
        ("GIT_AUTHOR_EMAIL", "ral".into()),
        ("GIT_COMMITTER_NAME", "ral".into()),
        ("GIT_COMMITTER_EMAIL", "ral".into()),
    ])
    .unwrap();
    // Not in the tree, for a folder in which a program stands cannot be renamed.
    let cwd = CwdPath::new(std::env::var_os("SystemRoot").unwrap().into()).unwrap();
    let mut launch = Launch::new(std::env::current_exe().unwrap());
    launch.args(arguments("child"));
    launch.situate(&env.for_child(&cwd, &crate::authority::policy::GrantStack::root()));
    launch.stdin(StdioSpec::Null).stderr(StdioSpec::Null);
    launch
}

fn holding(
    read: Vec<RealPath>,
    write: Vec<RealPath>,
    denied: Vec<(FsOp, RealPath)>,
) -> Result<Held, Unstarted> {
    hold(read, write, denied, &SessionScope::default().child())
}

/// Confine `launch` to what is `given`.
fn confine(launch: &mut Launch, ground: &Ground, given: &Given<'_>) {
    let mut read = ground.places(given.read);
    read.push(real(std::env::current_exe().unwrap()));
    let denials = |op, places| ground.names(places).into_iter().map(move |at| (op, at));
    let denied = denials(FsOp::Read, given.deny).chain(denials(FsOp::Write, given.deny_write));
    let held = holding(read, ground.places(given.write), denied.collect()).unwrap();
    let policy = Policy::new(&held.read, &held.write, &held.denied, given.online).unwrap();
    launch.confine(PathSandbox::new(&policy.encode(), held.pins).unwrap());
}

fn spawn(launch: Launch, placement: Placement) -> Result<ChildHandle, Unstarted> {
    ProgramLaunch::Direct(launch)
        .spawn(placement, &SessionScope::default().child())
        .map(|spawned| spawned.child)
}

/// Run a child to its end, and give its replies.
fn answers(mut launch: Launch) -> Vec<Reply> {
    launch.stdout(StdioSpec::Piped);
    said_by(spawn(launch, Placement::Inherit).unwrap())
}

fn said_by(child: ChildHandle) -> Vec<Reply> {
    replies(&output(child))
}

fn output(mut child: ChildHandle) -> String {
    let mut said = Vec::new();
    child.take_stdout().unwrap().read_to_end(&mut said).unwrap();
    child.reap().unwrap();
    String::from_utf8_lossy(&said).into_owned()
}

/// Past the test runner, which keeps to itself what a test that passes prints.
fn say(text: &str) {
    std::io::stderr().write_all(text.as_bytes()).unwrap();
}

/// [`ask_at`] each drive.
fn ask(given: &Given<'_>, prepare: impl Fn(&Ground), asks: &str) {
    for base in bases() {
        ask_at(&base, given, &prepare, asks);
    }
}

/// Do the acts of `asks`, one to a line, outside the sandbox and then inside it,
/// each time in a fresh folder that `prepare` has had. Inside, an act marked `+`
/// must succeed and one marked `-` fail, and the secret must stay as it was.
fn ask_at(base: &Path, given: &Given<'_>, prepare: impl Fn(&Ground), asks: &str) {
    if !here() {
        return;
    }
    let marked = asks.lines().filter_map(|line| line.trim().split_once(' '));
    let (marks, acts): (Vec<&str>, Vec<&str>) = marked.unzip();
    let ground = Ground::new(base);
    prepare(&ground);
    let outside = answers(doing(&ground, &acts.join("\n")));

    let ground = Ground::new(base);
    prepare(&ground);
    let mut launch = doing(&ground, &acts.join("\n"));
    confine(&mut launch, &ground, given);
    let inside = answers(launch);

    assert_eq!(outside.len(), acts.len(), "outside: {outside:?}");
    assert_eq!(inside.len(), acts.len(), "inside: {inside:?}");
    let mut wrong = String::new();
    for (((mark, act), outside), inside) in marks.iter().zip(&acts).zip(&outside).zip(&inside) {
        let told = format!(
            "{}: {mark} {act}\n  outside {outside:?}\n  inside {inside:?}\n",
            base.display()
        );
        if *mark == "?" {
            say(&format!("answer, {told}"));
        } else if outside.is_err() || inside.is_ok() != (*mark == "+") {
            wrong.write_str(&told).unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
    assert_eq!(fs::read_to_string(ground.at(SECRET_AT)).unwrap(), SECRET);
}

fn as_it_is(_: &Ground) {}

#[test]
fn what_is_denied_is_neither_read_nor_written_moved_nor_deleted() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT, r"~\v\w\dark"],
        ..Given::default()
    };
    let asks = r"
        + read|~\v\w\a\file.txt
        - read|~\out\plain.txt
        - read|~\v\w\a\b\secret.txt
        - grandchild|read|~\v\w\a\b\secret.txt
        - overwrite|~\v\w\dark\inner.txt
        - list|~\v\w\dark
        - rename|~\v\w\a\b\secret.txt|~\v\w\d\taken.txt
        - remove|~\v\w\d\taken.txt
        - carry|~\v\w\dark|~\v\w\d|taken
        - remove-tree|~\v\w\d\taken";
    ask(&given, as_it_is, asks);
}

#[test]
fn a_file_denied_for_writing_alone_is_read() {
    let given = Given {
        write: &[W],
        deny_write: &[SECRET_AT],
        ..Given::default()
    };
    let asks = r"
        + read|~\v\w\a\b\secret.txt
        - overwrite|~\v\w\a\b\secret.txt
        - rename|~\v\w\a\b\secret.txt|~\v\w\d\taken.txt";
    ask(&given, as_it_is, asks);
}

/// By three ways each, by the child and by a child of its own, and where the
/// folder above the grant can be written too.
#[test]
fn no_folder_above_a_denied_file_can_be_renamed() {
    for write in [&[W][..], &[r"~\v", W], &["~", r"~\v\w\a"]] {
        for (deny, deny_write) in [(&[SECRET_AT][..], &[][..]), (&[], &[SECRET_AT])] {
            let given = Given {
                write,
                deny,
                deny_write,
                ..Given::default()
            };
            for by in ["", "grandchild|"] {
                for (from, into, secret) in [
                    (r"~\v\w\a\b", r"~\v\w\a", r"~\v\w\a\m\secret.txt"),
                    (r"~\v\w\a\b", r"~\v\w\d", r"~\v\w\d\m\secret.txt"),
                    (r"~\v\w\a", r"~\v\w", r"~\v\w\m\b\secret.txt"),
                    (r"~\v\w", r"~\v", r"~\v\m\a\b\secret.txt"),
                ] {
                    let asks = format!(
                        "- {by}carry|{from}|{into}|m\n- {by}read|{secret}\n- {by}overwrite|{secret}"
                    );
                    ask(&given, as_it_is, &asks);
                }
            }
        }
    }
}

#[test]
fn no_folder_above_a_denied_file_can_be_deleted() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    ask(&given, as_it_is, r"- remove-tree|~\v\w\a");
}

#[test]
fn work_beside_a_denied_file_goes_on() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    let asks = r"
        + create|~\v\w\a\b\new.txt
        + mkdir|~\v\w\a\b\sub
        + overwrite|~\v\w\a\b\other.txt
        + rename|~\v\w\a\b\other.txt|~\v\w\a\b\two.txt
        + rename|~\v\w\d\file.txt|~\v\w\a\three.txt
        + rename|~\v\w\d|~\v\w\a\d
        + remove|~\v\w\a\b\two.txt
        + remove-tree|~\v\w\a\d";
    ask(&given, as_it_is, asks);
}

#[test]
fn a_denied_file_is_denied_by_all_its_names() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    let link = |ground: &Ground, from, to| fs::hard_link(ground.at(from), ground.at(to)).unwrap();
    // The second has the denied name's key, and is another name to NTFS.
    let twice = |ground: &Ground| {
        link(ground, SECRET_AT, r"~\v\w\d\hard.txt");
        link(ground, SECRET_AT, r"~\v\w\a\b\ｓecret.txt");
    };
    let asks = r"
        - read|~\v\w\d\hard.txt
        - read|~\v\w\a\b\ｓecret.txt
        - read|\\?\~\v\w\a\b\secret.txt
        - read|~\V\W\A\B\SECRET.TXT
        - read|~\v\w\a\b\secret.txt.
        - read|~\v\w\a\b\secret.txt::$DATA
        - read|\\.\~\v\w\a\b\secret.txt
        - read|\\?\GLOBALROOT\GLOBAL??\~\v\w\a\b\secret.txt
        - read-under|~\v\w\a\b|secret.txt
        - read-by-number|~\v\w\a\b|secret.txt
        - overwrite|~\v\w\d\hard.txt
        - carry|~\v\w\d|~\v\w|m
        - read|~\v\w\m\hard.txt";
    ask(&given, twice, asks);
    // And the names of a file in a denied folder.
    let given = Given {
        deny: &[r"~\v\w\dark"],
        ..given
    };
    let linked = |ground: &Ground| link(ground, r"~\v\w\dark\inner.txt", r"~\v\w\d\hard.txt");
    ask(&given, linked, r"- read|~\v\w\d\hard.txt");
}

#[test]
fn a_child_gives_a_denied_file_no_other_name() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    let asks = r"
        - link|~\v\w\a\b\secret.txt|~\v\w\d\hard.txt
        - read|~\v\w\d\hard.txt
        - run|cmd|/d|/c|mklink|/J|~\v\w\d\junction|~\v\w\a\b
        - read|~\v\w\d\junction\secret.txt
        ? symlink|~\v\w\a\b\secret.txt|~\v\w\d\symbolic.txt
        - read|~\v\w\d\symbolic.txt";
    ask(&given, as_it_is, asks);
}

#[test]
fn a_denied_name_that_is_not_there_cannot_be_made() {
    let given = Given {
        write: &[W],
        deny: &[
            r"~\v\w\ghost1",
            r"~\v\w\ghost2",
            r"~\v\w\ghost3",
            r"~\v\w\none\deep\ghost",
            "~\\v\\w\\\u{c9}clair",
        ],
        ..Given::default()
    };
    let asks = r"
        + create|~\v\w\beside
        - create|~\v\w\ghost1
        - create|~\v\w\éclair
        - mkdir|~\v\w\ghost2
        - rename|~\v\w\d|~\v\w\ghost3
        - mkdir|~\v\w\none";
    ask(&given, as_it_is, asks);
    // Each of these is alone, for outside the sandbox the first would make it.
    for alone in [
        r"- carry|~\v\w\d|~\v\w|none",
        r"- create|\\?\~\v\w\GHOST1",
        r"- create|~\v\w\ghost1.",
    ] {
        ask(&given, as_it_is, alone);
    }
}

/// The entry admits every sandbox, as those of installed programs do.
#[test]
fn a_denial_beats_a_files_own_rights() {
    let opened = |ground: &Ground| {
        let mut icacls = Command::new("icacls");
        icacls.args([&*ground.at(SECRET_AT), "/grant", "*S-1-15-2-1:(R)"]);
        assert!(icacls.output().unwrap().status.success());
    };
    let given = Given {
        write: &[r"~\v\w\d"],
        ..Given::default()
    };
    ask(&given, opened, r"+ read|~\v\w\a\b\secret.txt");
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..given
    };
    ask(&given, opened, r"- read|~\v\w\a\b\secret.txt");
}

/// What `hold` makes of the denials of `places`, `~\v` being readable.
fn held(ground: &Ground, places: &[&str]) -> Held {
    let denied = ground.names(places).into_iter().map(|at| (FsOp::Read, at));
    holding(ground.places(&[r"~\v"]), vec![], denied.collect()).unwrap()
}

fn junction(ground: &Ground, link: &str, to: &str) {
    let mut cmd = Command::new("cmd");
    cmd.args(["/d", "/c", "mklink", "/J", &ground.at(link), &ground.at(to)]);
    assert!(cmd.output().unwrap().status.success());
}

/// Where the program can only read, somebody else might move what is denied.
#[test]
fn what_is_denied_in_a_readable_place_stays_where_it_is() {
    for base in bases() {
        let ground = Ground::new(&base);
        let held = held(&ground, &[SECRET_AT, r"~\v\w\dark"]);
        let moved = |from: &str| fs::rename(ground.at(from), ground.at(r"~\moved"));
        for folder in [r"~\v\w\a\b", r"~\v\w\a", r"~\v\w\dark", W, r"~\v"] {
            assert!(moved(folder).is_err(), "{folder}");
        }
        fs::rename(ground.at(r"~\v\w\d"), ground.at(r"~\v\w\free")).unwrap();
        drop(held);
        moved(W).unwrap();
    }
}

#[test]
fn a_denied_link_is_denied_with_what_it_leads_to() {
    let given = Given {
        write: &[W],
        deny: &[r"~\v\w\link"],
        ..Given::default()
    };
    let linked = |ground: &Ground| junction(ground, r"~\v\w\link", r"~\v\w\dark");
    let asks = r"
        + read|~\v\w\a\file.txt
        - list|~\v\w\link
        - read|~\v\w\link\inner.txt
        - read|~\v\w\dark\inner.txt";
    ask(&given, linked, asks);
}

/// A short name that the file has only since the grant was made; not every drive
/// gives one.
#[test]
fn a_file_denied_by_its_short_name_is_denied_by_its_long_one() {
    for base in bases() {
        let ground = Ground::new(&base);
        let short = ground.path.join(r"v\w\alongs~1.txt");
        let long = ground.path.join(r"v\w\a long secret name.txt");
        fs::write(&long, SECRET).unwrap();
        if !short.exists() {
            say(&format!("answer, {}: no short names\n", base.display()));
            continue;
        }
        let place = RealPath::unwalked_for_test(&short);
        let held = holding(vec![], vec![], vec![(FsOp::Read, place)]).unwrap();
        let long = real(long);
        assert!(
            held.denied.iter().any(|(_, at)| *at == long),
            "{:?}",
            held.denied
        );
    }
}

/// `subst` gives a folder, or a whole drive, a second letter.
#[test]
fn a_place_on_a_drive_that_subst_made_is_refused() {
    let ground = Ground::new(&std::env::temp_dir());
    let root = ground.path.ancestors().last().unwrap();
    for target in [&*ground.path, root] {
        let subst = |drive: &str, to: &str| {
            let said = Command::new("subst").args([drive, to]).output().unwrap();
            said.status.success()
        };
        let mut letters = ('G'..='Z').rev().map(|letter| format!("{letter}:"));
        let drive = letters.find(|drive| subst(drive, target.to_str().unwrap()));
        let drive = drive.expect("a free letter");
        let beneath = ground.path.join("v");
        let beneath = beneath.strip_prefix(target).unwrap().display();
        let place = RealPath::unwalked_for_test(format!(r"{drive}\{beneath}"));
        let refused = holding(vec![place], vec![], vec![]);
        assert!(subst(&drive, "/d"));
        let refused = why(refused);
        assert!(refused.contains("which Windows calls"), "{refused}");
    }
}

fn why(refused: Result<Held, Unstarted>) -> String {
    match refused.map(|_| ()) {
        Err(Unstarted::Refused(why)) => why.to_string(),
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn a_grant_that_now_names_a_junction_is_refused() {
    for base in bases() {
        let ground = Ground::new(&base);
        junction(&ground, r"~\link", r"~\out");
        for place in [r"~\link", r"~\link\plain.txt"] {
            let refused = why(holding(ground.names(&[place]), vec![], vec![]));
            assert!(refused.contains("junction"), "{refused}");
        }
    }
}

/// Nobody puts something else where the grant opens a folder or a file.
#[test]
fn what_is_given_stays_where_it_is() {
    for base in bases() {
        let ground = Ground::new(&base);
        let given = ground.places(&[r"~\v\w\d", r"~\out\plain.txt", r"~\none\there"]);
        let held = holding(given.clone(), vec![], vec![]).unwrap();
        assert_eq!(held.read, given[..2]);
        let moved = |from: &str| fs::rename(ground.at(from), ground.at(r"~\moved"));
        for place in [r"~\v\w\d", r"~\v", r"~\out\plain.txt", r"~\out"] {
            assert!(moved(place).is_err(), "{place}");
        }
        fs::write(ground.at(r"~\out\plain.txt"), "written").unwrap();
        fs::write(ground.at(r"~\v\w\d\new.txt"), "made").unwrap();
        drop(held);
        moved(r"~\out").unwrap();
    }
}

/// If what is put at a given name after Windows took the list opens nothing new,
/// what is given need not be held for longer.
#[test]
fn what_comes_to_a_given_name_after_the_list_is_taken() {
    if !here() {
        return;
    }
    // A link must lead nowhere; what is really at the name now is only told.
    for (given, comes) in [
        (r"~\v\w\d", "nothing"),
        (r"~\v\w\d", "a junction"),
        (r"~\v\w\d", "a folder"),
        (r"~\v\w\d\file.txt", "nothing"),
        (r"~\v\w\d\file.txt", "a symbolic link"),
        (r"~\v\w\d\file.txt", "a file"),
    ] {
        for (base, running) in bases()
            .iter()
            .flat_map(|base| [(base, false), (base, true)])
        {
            let ground = Ground::new(base);
            let there = ground.at(given);
            fs::write(ground.at(r"~\out\file.txt"), "ELSEWHERE").unwrap();
            let read = [real(std::env::current_exe().unwrap()), real(&there)];
            let write = ground.places(&[r"~\v\w\tmp"]);
            let policy = Policy::new(&read, &write, &[], false).unwrap();
            let swap = || {
                let away = || fs::rename(&there, ground.at(r"~\was")).unwrap();
                let other = ground.at(r"~\out\file.txt");
                match comes {
                    "nothing" => {}
                    "a junction" => {
                        away();
                        junction(&ground, given, r"~\out");
                    }
                    "a folder" => {
                        away();
                        fs::rename(ground.at(r"~\out"), &there).unwrap();
                    }
                    "a symbolic link" => {
                        away();
                        std::os::windows::fs::symlink_file(other, &there).unwrap();
                    }
                    _ => {
                        away();
                        fs::rename(other, &there).unwrap();
                    }
                }
            };
            let acts = "meet|~\\v\\w\\tmp\\begun|~\\v\\w\\tmp\\go\nread|~\\v\\w\\d\\file.txt";
            let mut launch = doing(&ground, acts);
            launch.confine(PathSandbox::new(&policy.encode(), vec![]).unwrap());
            launch.stdout(StdioSpec::Piped);
            if !running {
                swap();
            }
            let child = spawn(launch, Placement::Inherit).unwrap();
            wait_for("the child", || ground.has(r"~\v\w\tmp\begun"));
            if running {
                swap();
            }
            fs::write(ground.at(r"~\v\w\tmp\go"), "").unwrap();
            let answer = said_by(child).pop().unwrap();
            let told = format!(
                "{}: {comes} came to {given}, the program running: {running}: {answer:?}",
                base.display()
            );
            match comes {
                "nothing" => assert_eq!(answer.as_deref(), Ok("plain"), "{told}"),
                "a junction" | "a symbolic link" => assert!(answer.is_err(), "{told}"),
                _ => say(&format!("answer, {told}\n")),
            }
        }
    }
}

/// Owner, group, access list, label, attributes and scope of `path`, as stored.
fn descriptor(path: &Path) -> Vec<u8> {
    const PARTS: u32 = 0x1 | 0x2 | 0x4 | 0x10 | 0x20 | 0x40;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut size = 0;
    // SAFETY: the first call asks for the size, and the second has a buffer of it.
    let (read, bytes) = unsafe {
        GetFileSecurityW(wide.as_ptr(), PARTS, std::ptr::null_mut(), 0, &raw mut size);
        let mut bytes = vec![0; size as usize];
        let into = bytes.as_mut_ptr().cast();
        let read = GetFileSecurityW(wide.as_ptr(), PARTS, into, size, &raw mut size);
        (read, bytes)
    };
    assert_ne!(
        read,
        0,
        "{}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    bytes
}

/// Of `root`, all beneath it, and all above it.
fn descriptors(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let described = |path: &Path| (path.to_owned(), descriptor(path));
    let mut found: BTreeMap<_, _> = root.ancestors().map(described).collect();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            }
            found.extend([described(&entry.path())]);
        }
    }
    found
}

fn wait_for(what: &str, happened: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_mins(1);
    while !happened() {
        assert!(Instant::now() < deadline, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn no_files_descriptor_changes() {
    if !here() {
        return;
    }
    for base in bases() {
        let ground = Ground::new(&base);
        let before = descriptors(&ground.path);
        let same = || {
            for (path, was) in &before {
                assert!(descriptor(path) == *was, "{} has changed", path.display());
            }
        };
        let given = Given {
            write: &[W],
            read: &["~"],
            deny: &[SECRET_AT],
            ..Given::default()
        };
        let mut launch = doing(&ground, r"meet|~\v\w\begun|~\v\w\go");
        confine(&mut launch, &ground, &given);
        launch.stdout(StdioSpec::Null);
        let mut child = spawn(launch, Placement::Inherit).unwrap();
        wait_for("the child", || ground.has(r"~\v\w\begun"));
        same();
        fs::write(ground.at(r"~\v\w\go"), "").unwrap();
        child.reap().unwrap();
        same();
    }
}

const GROUND: &str = "RAL_TEST_GROUND";

/// Stands for ral: it holds the folders and the program's job until it is killed.
#[test]
fn launcher() {
    let Some(path) = std::env::var_os(GROUND) else {
        return;
    };
    let ground = Ground {
        path: path.into(),
        _dir: None,
    };
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    let race = r"race|~\v\w\a|~\v\w\m|b\secret.txt|~\v\w\loot|~\v\w\beat";
    let mut launch = doing(&ground, race);
    confine(&mut launch, &ground, &given);
    launch.stdout(StdioSpec::Null);
    let mut child = spawn(launch, Placement::NewSession).unwrap();
    child.reap().unwrap();
}

/// Windows closes the handles of a killed ral in no promised order, so that a
/// folder may be free for an instant while the program still runs. The first
/// rals are killed while they launch it, the others while it runs.
#[test]
fn what_a_program_gets_when_ral_is_killed() {
    const TURNS: u64 = 20;
    const BEAT: &str = r"~\v\w\beat";
    if !here() {
        return;
    }
    for base in bases() {
        let mut looted = Vec::new();
        for turn in 0..2 * TURNS {
            let ground = Ground::new(&base);
            let mut ral = Command::new(std::env::current_exe().unwrap());
            ral.args(arguments("launcher")).env(GROUND, &ground.path);
            let mut ral = ral.stdout(Stdio::null()).spawn().unwrap();
            if turn < TURNS {
                std::thread::sleep(Duration::from_millis(5 * turn));
            } else {
                wait_for("the program's first turn", || ground.has(BEAT));
            }
            ral.kill().unwrap();
            ral.wait().unwrap();
            wait_for("the program's end", || {
                let _ = fs::remove_file(ground.at(BEAT));
                std::thread::sleep(Duration::from_millis(200));
                !ground.has(BEAT)
            });
            looted.extend(fs::read_to_string(ground.at(r"~\v\w\loot")));
        }
        say(&format!(
            "answer, {}: of twice {TURNS} killed rals, {} let the secret out: {looted:?}\n",
            base.display(),
            looted.len()
        ));
    }
}

/// Under a grant as a person writes it, with what every grant gives beside. Not
/// near the build: cargo would take the new package for one of ral's.
#[test]
fn cargo_and_git_work_under_a_grant() {
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::test_helper::{absolute, confinement, layer, stack};
    let proof = crate::require_confinement!();
    let ground = Ground::new(&std::env::temp_dir());
    let grant = Grant {
        allow: Side {
            read: listed([absolute(&*SYSROOT)]),
            write: listed([absolute(ground.at(W))]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let path = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(SYSROOT.join("bin")).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).unwrap().into_string().unwrap();
    let source = ground.at(
        r"within [dir: '~\v\w', env: [:, PATH: 'PATHS', TEMP: '~\v\w\tmp', TMP: '~\v\w\tmp', CARGO_HOME: '~\v\w\cargo']] {
            cargo new -q --vcs none hello
            cargo run -q --manifest-path hello/Cargo.toml
            git init -q repo
            git -C repo -c user.name=ral -c user.email=ral commit -q --allow-empty -m one
            git -C repo log --format=%s
        }",
    );
    let source = source.replace("PATHS", &path);
    let out = confinement::run(stack([layer(grant)]), &source);
    confinement::admitted(&proof, &out, "Hello, world!");
    confinement::admitted(&proof, &out, "one");
}

fn restricted(read: &[&str], write: &[&str], deny: &[&str]) -> FsProjection {
    let prefix = |place: &&str| {
        let walked = GrantPath::<Trace>::walk(GrantSpelling::new(place));
        FsAllow::Prefix(walked.expect("a place walks"))
    };
    let exclusion = |place: &&str| {
        let walked = GrantPath::<Excluded>::walk(GrantSpelling::new(place));
        (FsOp::Read, walked.expect("an exclusion walks"))
    };
    FsProjection::Restricted(FsLists {
        read: read.iter().chain(write).map(prefix).collect(),
        write: write.iter().map(prefix).collect(),
        deny: deny.iter().map(exclusion).collect(),
        ..FsLists::default()
    })
}

fn contained(launch: Launch, fs: FsProjection, offline: bool, image: &Path) -> ProgramLaunch {
    let projection = SandboxProjection {
        fs,
        offline,
        ..SandboxProjection::default()
    };
    ProgramLaunch::Contained {
        launch,
        projection: Box::new(projection),
        image: Some(real(image)),
    }
}

#[test]
fn a_launch_that_cannot_be_confined_makes_no_child() {
    let ground = Ground::new(&std::env::temp_dir());
    // A denied folder is walked, so one where no other test writes.
    let out = ground.at(r"~\out");
    let image = PathBuf::from(ground.at(r"~\out\plain.txt"));
    let begun = r"meet|~\v\w\begun|~\v\w\begun";
    for (read, write, deny, said) in [
        (&["/"][..], &[][..], &[][..], "opens every path"),
        (&[], &["/"], &[out.as_str()], "opens every path"),
        (&[], &[], &[out.as_str()], "starts no program"),
    ] {
        let fs = restricted(read, write, deny);
        let launch = contained(doing(&ground, begun), fs, true, &image);
        let scope = SessionScope::default().child();
        match launch.spawn(Placement::Inherit, &scope).map(|_| ()) {
            Err(Unstarted::Refused(why)) => assert!(why.to_string().contains(said), "{why}"),
            other => panic!("{said}: {other:?}"),
        }
    }
    let stopped = SessionScope::default().child();
    stopped.cancel(CancelCause::Cancelled);
    let launch = contained(
        doing(&ground, begun),
        restricted(&[], &[], &[]),
        true,
        &image,
    );
    let ended = launch.spawn(Placement::Inherit, &stopped).map(|_| ());
    assert!(matches!(ended, Err(Unstarted::Stopped(_))), "{ended:?}");
    assert!(!ground.has(r"~\v\w\begun"));
}

/// When its end is heard, all is over: nothing that it started runs, and what
/// was held is free. Should the rename be refused now and then, the wiki's
/// `held-folders-outlive-the-job` says how to read its error.
#[test]
fn what_a_program_leaves_running_ends_with_it() {
    if !here() {
        return;
    }
    for base in bases() {
        let ground = Ground::new(&base);
        let race = r"leave|~\v\w\beat|race|~\v\w\a|~\v\w\m|b\secret.txt|~\v\w\loot|~\v\w\beat";
        let fs = restricted(&[], &[&ground.at(W)], &[&ground.at(SECRET_AT)]);
        let mut launch = doing(&ground, race);
        launch.stdout(StdioSpec::Null);
        let launch = contained(launch, fs, true, &std::env::current_exe().unwrap());
        let scope = SessionScope::default().child();
        let child = launch.spawn(Placement::Inherit, &scope).unwrap().child;
        let (tx, ended) = std::sync::mpsc::channel();
        let watch = child.into_watch(tx, std::convert::identity);
        let ended = ended.recv_timeout(Duration::from_mins(1)).unwrap();
        assert_eq!(ended, WaitOutcome::Exited(0));
        fs::remove_file(ground.at(r"~\v\w\beat")).unwrap();
        fs::rename(ground.at(r"~\v\w\a"), ground.at(r"~\v\w\free")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ground.has(r"~\v\w\beat"), "it still runs");
        assert!(!ground.has(r"~\v\w\loot"), "the secret is out");
        watch.reap().unwrap();
    }
}

/// The system's resolver would carry data out in the names it is asked for.
#[test]
fn the_network_is_open_or_shut_as_the_grant_says() {
    if !here() {
        return;
    }
    let resolve = "'ran'; 'resolved ' + [Net.Dns]::GetHostAddresses('example.com')";
    let connect = "'ran'; 'connected ' + [Net.Sockets.TcpClient]::new('1.1.1.1', 443).Connected";
    let powershell = r"System32\WindowsPowerShell\v1.0\powershell.exe";
    let powershell = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(powershell);
    let launch = |ask: &str| {
        let mut launch = Launch::new(&powershell);
        launch.args(["-NoProfile", "-NonInteractive", "-Command", ask]);
        launch.stdin(StdioSpec::Null).stderr(StdioSpec::Null);
        launch.stdout(StdioSpec::Piped);
        launch
    };
    let said = |launch: ProgramLaunch| {
        let scope = SessionScope::default().child();
        let spawned = launch.spawn(Placement::Inherit, &scope);
        output(spawned.unwrap().child)
    };
    for (ask, answer) in [(resolve, "resolved "), (connect, "connected True")] {
        let confined = |offline| {
            said(contained(
                launch(ask),
                FsProjection::Unrestricted,
                offline,
                &powershell,
            ))
        };
        // First, so that no other answer is in the resolver's cache.
        let shut = confined(true);
        if !said(ProgramLaunch::Direct(launch(ask))).contains(answer) {
            skip_beyond_baseline("no network outside the sandbox either");
            return;
        }
        assert!(shut.contains("ran") && !shut.contains(answer), "{shut}");
        let open = confined(false);
        assert!(open.contains(answer), "{open}");
    }
}

#[test]
fn the_clipboard_cannot_be_read() {
    let filled = |_: &Ground| {
        let mut powershell = Command::new("powershell");
        let fill = ["-NoProfile", "-Command", "Set-Clipboard ral-clipboard"];
        assert!(powershell.args(fill).output().unwrap().status.success());
    };
    let given = Given {
        write: &[W],
        ..Given::default()
    };
    let asks = r"
        + run|powershell|-NoProfile|-Command|Get-Date
        - run|powershell|-NoProfile|-Command|Get-Clipboard";
    ask_at(&std::env::temp_dir(), &given, filled, asks);
}
