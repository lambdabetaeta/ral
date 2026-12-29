//! What Windows 11's sandbox by path holds, asked of the thing itself. Every act
//! is done outside it too, where it must succeed, so that a refusal is its own.
//! What is not known is asked with `?`: the test tells the answer, judging none.

mod act;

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

use super::environment::Environment;
use super::hold::{self, Held, hold};
use super::policy::Policy;
use crate::authority::policy::FsOp;
use crate::authority::sandbox::ProgramLaunch;
use crate::environ::EnvVars;
use crate::fact::LaunchFailure;
use crate::path::{CwdPath, RealPath};
use crate::process::{ChildHandle, Launch, Placement, SessionScope, StdioSpec, Unstarted};
use crate::test_helper::confinement::skip_beyond_baseline;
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
    let nothing = Policy::new(&[], &[], &[], None, false).unwrap();
    match Environment::new(&nothing) {
        Ok(_) => true,
        Err(LaunchFailure::Unavailable(why)) => {
            skip_beyond_baseline(why);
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

    /// `text` with the folder's path for `~`.
    fn at(&self, text: &str) -> String {
        text.replace('~', self.path.to_str().unwrap())
    }

    fn has(&self, place: &str) -> bool {
        Path::new(&self.at(place)).exists()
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
    list: Option<&'a str>,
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
    launch.situate(&env.for_child(&cwd, false)).unwrap();
    launch.stdin(StdioSpec::Null).stderr(StdioSpec::Null);
    launch
}

/// Confine `launch` to what is `given`. The caller must keep what is held until
/// the child has ended.
#[must_use]
fn confine(launch: &mut Launch, ground: &Ground, given: &Given<'_>) -> Held {
    let mut read = ground.places(given.read);
    read.push(real(std::env::current_exe().unwrap()));
    let write = ground.places(given.write);
    for place in read.iter().chain(&write) {
        assert!(
            hold::stands(place).unwrap(),
            "{}",
            place.as_path().display()
        );
    }
    let denials = |op, places| ground.places(places).into_iter().map(move |at| (op, at));
    let denied = denials(FsOp::Read, given.deny)
        .chain(denials(FsOp::Write, given.deny_write))
        .collect();
    let held = hold(denied, &write, &SessionScope::default().child()).unwrap();
    let list = given.list.map(|place| real(ground.at(place)));
    let policy = Policy::new(&read, &write, &held.denied, list.as_ref(), false).unwrap();
    launch.confine(Box::new(Environment::new(&policy).unwrap()));
    held
}

fn spawn(launch: Launch, placement: Placement) -> Result<ChildHandle, Unstarted> {
    ProgramLaunch::Direct(launch)
        .spawn(placement, &SessionScope::default().child())
        .map(|spawned| spawned.child)
}

/// Run a child to its end, and give its replies.
fn answers(mut launch: Launch) -> Vec<Reply> {
    launch.stdout(StdioSpec::Piped);
    said_by(spawn(launch, Placement::inherit()).unwrap())
}

fn said_by(mut child: ChildHandle) -> Vec<Reply> {
    let mut said = Vec::new();
    child.take_stdout().unwrap().read_to_end(&mut said).unwrap();
    child.reap().unwrap();
    replies(&String::from_utf8_lossy(&said))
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
    let held = confine(&mut launch, &ground, given);
    let inside = answers(launch);
    drop(held);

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
    let link = |ground: &Ground, from| {
        fs::hard_link(ground.at(from), ground.at(r"~\v\w\d\hard.txt")).unwrap();
    };
    let asks = r"
        - read|~\v\w\d\hard.txt
        - read|\\?\~\v\w\a\b\secret.txt
        - read|~\V\W\A\B\SECRET.TXT
        - read|~\v\w\a\b\secret.txt.
        - read|~\v\w\a\b\secret.txt::$DATA
        - overwrite|~\v\w\d\hard.txt
        - carry|~\v\w\d|~\v\w|m
        - read|~\v\w\m\hard.txt";
    ask(&given, |ground| link(ground, SECRET_AT), asks);
    // And the names of a file in a denied folder.
    let given = Given {
        deny: &[r"~\v\w\dark"],
        ..given
    };
    let linked = |ground: &Ground| link(ground, r"~\v\w\dark\inner.txt");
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
        ? read|~\v\w\d\symbolic.txt";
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
        ],
        ..Given::default()
    };
    let asks = r"
        + create|~\v\w\beside
        - create|~\v\w\ghost1
        - mkdir|~\v\w\ghost2
        - rename|~\v\w\d|~\v\w\ghost3
        - mkdir|~\v\w\none";
    ask(&given, as_it_is, asks);
    ask(&given, as_it_is, r"- carry|~\v\w\d|~\v\w|none");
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

#[test]
fn a_listed_folder_shows_names_alone_and_none_of_a_denied_one() {
    let asks = r"
        + list|~\out
        - read|~\out\plain.txt
        - create|~\out\new.txt
        - list|~\v\w\dark";
    for write in [W, r"~\v\w\d"] {
        let given = Given {
            write: &[write],
            deny: &[r"~\v\w\dark"],
            list: Some("~"),
            ..Given::default()
        };
        ask(&given, as_it_is, asks);
    }
}

/// ral refuses it before Windows is asked, for what Windows makes of it is unknown.
#[test]
fn a_grant_that_now_names_a_junction_is_refused() {
    if !here() {
        return;
    }
    for base in bases() {
        let ground = Ground::new(&base);
        let (link, out) = (ground.at(r"~\link"), ground.at(r"~\out"));
        let mut cmd = Command::new("cmd");
        let made = cmd.args(["/d", "/c", "mklink", "/J", &link, &out]).output();
        assert!(made.unwrap().status.success());
        let link = RealPath::unwalked_for_test(&link);
        let refused = hold::stands(&link).unwrap_err().to_string();
        assert!(refused.contains("junction"), "{refused}");

        let read = [real(std::env::current_exe().unwrap()), link];
        let policy = Policy::new(&read, &[], &[], None, false).unwrap();
        let mut launch = doing(&ground, r"read|~\link\plain.txt");
        launch.confine(Box::new(Environment::new(&policy).unwrap()));
        let answer = answers(launch);
        say(&format!(
            "answer, {}: Windows, given a junction to read: {answer:?}\n",
            base.display()
        ));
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
        let _held = confine(&mut launch, &ground, &given);
        launch.stdout(StdioSpec::Null);
        let mut child = spawn(launch, Placement::inherit()).unwrap();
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
    let race = r"race|~\v\w\a|~\v\w\m|~\v\w\m\b\secret.txt|~\v\w\loot|~\v\w\beat";
    let mut launch = doing(&ground, race);
    let _held = confine(&mut launch, &ground, &given);
    launch.stdout(StdioSpec::Null);
    let mut child = spawn(launch, Placement::NewSession).unwrap();
    child.reap().unwrap();
}

/// Windows closes the handles of a killed ral in no promised order, so that a
/// folder may be free for an instant while the program still runs.
#[test]
fn what_a_program_gets_when_ral_is_killed() {
    const TURNS: usize = 20;
    const BEAT: &str = r"~\v\w\beat";
    if !here() {
        return;
    }
    for base in bases() {
        let mut looted = 0;
        for _ in 0..TURNS {
            let ground = Ground::new(&base);
            let mut ral = Command::new(std::env::current_exe().unwrap());
            ral.args(arguments("launcher")).env(GROUND, &ground.path);
            let mut ral = ral.stdout(Stdio::null()).spawn().unwrap();
            wait_for("the program's first turn", || ground.has(BEAT));
            ral.kill().unwrap();
            ral.wait().unwrap();
            wait_for("the program's end", || {
                let _ = fs::remove_file(ground.at(BEAT));
                std::thread::sleep(Duration::from_millis(200));
                !ground.has(BEAT)
            });
            looted += usize::from(ground.has(r"~\v\w\loot"));
        }
        say(&format!(
            "answer, {}: of {TURNS} killed rals, {looted} let the secret out\n",
            base.display()
        ));
    }
}

/// Not beside the build: cargo would take the new package for one of ral's.
#[test]
fn what_cargo_and_git_can_do() {
    let var = |name| std::env::var(name).unwrap();
    let studio = format!(r"{}\Microsoft\VisualStudio", var("ProgramData"));
    let read = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"].map(var);
    let read: Vec<&str> = (read.iter().map(String::as_str))
        .chain([&*studio, SYSROOT.to_str().unwrap()])
        .collect();
    let given = Given {
        write: &[W],
        read: &read,
        list: Some(r"~\v"),
        ..Given::default()
    };
    let asks = r"
        + run|cargo|new|-q|--vcs|none|~\v\w\hello
        ? run|cargo|build|-q|--manifest-path|~\v\w\hello\Cargo.toml
        ? run|~\v\w\hello\target\debug\hello.exe
        ? run|cargo|new|-q|~\v\w\shop
        ? run|git|init|-q|~\v\w\repo
        ? run|git|-C|~\v\w\repo|commit|-q|--allow-empty|-m|one";
    ask_at(&std::env::temp_dir(), &given, as_it_is, asks);
}

/// With Windows' own limit on it and without, and whether that limit suffers the
/// job of ral's own that every program is to have.
#[test]
fn whether_the_clipboard_can_be_read() {
    if !here() {
        return;
    }
    let ground = Ground::new(&std::env::temp_dir());
    let mut powershell = Command::new("powershell");
    let fill = ["-NoProfile", "-Command", "Set-Clipboard ral-clipboard"];
    let filled = powershell.args(fill).output().unwrap().status;
    let read = r"run|powershell|-NoProfile|-Command|Get-Clipboard";
    let outside = answers(doing(&ground, read));
    say(&format!(
        "answer, the clipboard: filled {filled}, outside {outside:?}\n"
    ));

    let own = real(std::env::current_exe().unwrap());
    let write = ground.places(&[W]);
    for shut in [false, true] {
        for placement in [Placement::inherit(), Placement::NewSession] {
            let how = format!("limit {shut}, {placement:?}");
            let mut policy =
                Policy::new(std::slice::from_ref(&own), &write, &[], None, false).unwrap();
            policy.clipboard_shut = shut;
            let answer = Environment::new(&policy).map(|environment| {
                let mut launch = doing(&ground, read);
                launch.confine(Box::new(environment));
                launch.stdout(StdioSpec::Piped);
                spawn(launch, placement).map(said_by)
            });
            say(&format!("answer, the clipboard, {how}: {answer:?}\n"));
        }
    }
}
