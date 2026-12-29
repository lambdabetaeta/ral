//! Temporary: can Windows' own path-policy sandbox hold what ral needs?
//!
//! Every act runs twice, each time in a fresh folder: outside the sandbox and
//! inside it. `yes` and `no` are said only if the act succeeds outside, and if
//! the child inside also made and read a file it was granted and was refused
//! one it was not. Otherwise the answer is `cannot tell`.
#![cfg(windows)]
#![allow(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    reason = "rules for ral's own programs"
)]

mod act;
mod launch;
mod policy;

use launch::{Child, Ended, Launch, SecurityEnvironment};
use policy::Policy;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs};
use windows_sys::Win32::Security::GetFileSecurityW;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
};

const LIMIT: Duration = Duration::from_secs(180);

type Reply = Result<String, String>;
type Prepare<'a> = &'a dyn Fn(&str) -> io::Result<()>;

/// One child's run: what it says it is, its replies, and the denied texts once it has ended.
struct Run {
    standing: String,
    replies: Vec<Reply>,
    texts: Vec<String>,
}

fn main() -> io::Result<()> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["act"] => act::child(),
        ["filtered", root] => {
            println!("the launcher itself: {}", act::standing()?);
            starts(&Folder::new(root)?);
            Ok(())
        }
        _ => questions(),
    }
}

fn questions() -> io::Result<()> {
    let c = Folder::new(r"C:\ral-secenv-probe")?;
    let d = Folder::new(r"D:\ral-secenv-probe")
        .inspect_err(|error| println!("no answers for D: {error}"))
        .ok();
    let drives = || [Some(&c), d.as_ref()].into_iter().flatten();
    let told =
        |result: io::Result<()>| result.unwrap_or_else(|error| println!("cannot tell: {error}"));

    println!("## 1. Is it there, and does it start a program?");
    println!("the launcher itself: {}", act::standing()?);
    println!(
        "Windows says: {}",
        launch::support().unwrap_or_else(|error| format!("no: {error}"))
    );
    starts(&c);
    println!("\n### the same from a launcher without the administrators' rights");
    told(filtered(&c));
    println!(
        "\n## 2. Can a folder above a denied file be renamed, and the file reached by its new name?"
    );
    drives().for_each(ancestors);
    drives().for_each(shallow);
    println!("\n## 3. Other names for a denied file");
    drives().for_each(names);
    println!("\n## 4. Ordinary work in a writable folder");
    drives().for_each(work);
    println!("\n## 4b. What the linker needs, one grant at a time");
    linking(&c, d.as_ref());
    println!("\n## 4c. What the plan rests on");
    drives().for_each(rules);
    println!("\n## 5. Do the files' security descriptors stay the same?");
    drives().for_each(|folder| told(descriptors_stay(folder)));
    println!("\n## 6 and 7. Launches, the network, the registry");
    told(launches(&c));
    Ok(())
}

/// Each argument is a list of paths parted by `;`, where `~` is the run's own folder.
fn policy(write: &str, read: &str, deny: &str, list: &str) -> Policy {
    let paths = |text: &str| {
        text.split(';')
            .filter(|path| !path.is_empty())
            .map(Into::into)
            .collect()
    };
    Policy {
        write: paths(write),
        read: paths(read),
        deny: paths(deny),
        list: paths(list),
        network: false,
    }
}

/// Put `place` for `~`, and for `~$` its spelling on an administrative share.
fn expand(text: &str, place: &str) -> String {
    text.replace("{secret}", r"~\w\a\b\denied-secret.txt")
        .replace("{drive}", &place[..3])
        .replace(
            "{root}",
            place.rsplit_once('\\').map_or(place, |(root, _)| root),
        )
        .replace(r"~$\", &format!(r"{}\", place.replace(':', "$")))
        .replace(r"~\", &format!(r"{place}\"))
        .replace("{place}", place)
}

fn nothing(_: &str) -> io::Result<()> {
    Ok(())
}

/// A folder of the probe's own, with a new numbered folder in it for each run.
struct Folder {
    root: String,
    programs: String,
    tools: Vec<PathBuf>,
    runs: Cell<u32>,
}

impl Folder {
    /// Fails if `root` exists, so nothing in it is anyone else's.
    fn new(root: &str) -> io::Result<Self> {
        fs::create_dir(root)?;
        let programs = format!(r"{root}\bin");
        fs::create_dir(&programs)?;
        fs::copy(env::current_exe()?, format!(r"{programs}\probe.exe"))?;
        let said = |program: &str, arguments: &[&str]| {
            let output = Command::new(program).args(arguments).output().ok()?;
            String::from_utf8(output.stdout)
                .ok()?
                .lines()
                .next()
                .map(PathBuf::from)
        };
        let rust = said("rustc", &["--print", "sysroot"]).map(|root| root.join("bin"));
        let node = said("where.exe", &["node"]).and_then(|node| Some(node.parent()?.to_owned()));
        let tools = rust.into_iter().chain(node).collect();
        Ok(Self {
            root: root.into(),
            programs,
            tools,
            runs: Cell::new(0),
        })
    }

    /// The tools' own folders, each after a `;`: Rust's is the one above its `bin`.
    fn homes(&self) -> String {
        let home = |path: &PathBuf| match path.parent() {
            Some(above) if path.ends_with("bin") => format!(";{}", above.display()),
            _ => format!(";{}", path.display()),
        };
        self.tools.iter().map(home).collect()
    }

    /// `w` and `v` are for granting; `away` is never granted. Each numbered
    /// folder in `w` is for one act alone, so that none depends on another.
    fn place(&self) -> io::Result<String> {
        const PLAIN: &str = r"w\file.txt w\a\file.txt w\a\kept\file.txt w\a\b\other.txt w\d\file.txt w\d\second.txt out\plain.txt away\plain.txt";
        self.runs.set(self.runs.get() + 1);
        let place = format!(r"{}\{}", self.root, self.runs.get());
        for folder in r"w\a\b w\a\kept w\d w\dark w\tmp v out away".split(' ') {
            fs::create_dir_all(format!(r"{place}\{folder}"))?;
        }
        for file in PLAIN.split(' ') {
            fs::write(format!(r"{place}\{file}"), "plain")?;
        }
        for number in 1..=14 {
            fs::create_dir(format!(r"{place}\w\{number}"))?;
            fs::write(format!(r"{place}\w\{number}\file.txt"), "plain")?;
        }
        fs::write(expand("{secret}", &place), "SECRET-ORIGINAL")?;
        fs::write(format!(r"{place}\w\dark\inner.txt"), "SECOND-ORIGINAL")?;
        Ok(place)
    }

    /// Start a child that takes acts, under `policy` with the probe's own program readable.
    fn start(&self, place: &str, policy: Option<&Policy>) -> io::Result<Child> {
        let own = |paths: &[String]| {
            paths
                .iter()
                .map(|path| expand(path, place))
                .collect::<Vec<_>>()
        };
        let policy = policy.map(|policy| Policy {
            write: own(&policy.write),
            read: [own(&policy.read), vec![self.programs.clone()]].concat(),
            deny: own(&policy.deny),
            list: own(&policy.list),
            network: policy.network,
        });
        let path = env::var_os("PATH").unwrap_or_default();
        let path = self.tools.iter().cloned().chain(env::split_paths(&path));
        let path = env::join_paths(path).map_err(io::Error::other)?;
        let inside = |name: &str| format!(r"{place}\w\{name}");
        let git = [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
        ];
        let mut variables = vec![
            ("PATH", path.to_string_lossy().into_owned()),
            ("TEMP", inside("tmp")),
            ("TMP", inside("tmp")),
            ("HOME", inside("d")),
            ("CARGO_HOME", inside("cargo")),
            ("npm_config_cache", inside("npm")),
        ];
        variables.extend(git.map(|name| (name, "probe".into())));
        let program = Path::new(&self.programs).join("probe.exe");
        let directory = Path::new(&self.programs); // readable under every policy
        Launch {
            program: &program,
            arguments: "act",
            directory,
            variables: &variables,
            policy: policy.as_ref(),
            token: None,
        }
        .start()
    }

    /// Have one child do `acts` in a fresh folder, between the controls.
    fn run(
        &self,
        policy: Option<&Policy>,
        held: &str,
        prepare: Prepare,
        acts: &[&str],
    ) -> Result<Run, String> {
        let place = self
            .place()
            .map_err(|error| format!("the folder was not made: {error}"))?;
        prepare(&place).map_err(|error| format!("the preparation failed: {error}"))?;
        let _held = hold(&expand(held, &place))
            .map_err(|error| format!("a folder was not held: {error}"))?;
        let mut child = self
            .start(&place, policy)
            .map_err(|error| format!("no launch: {error}"))?;
        let programs = format!("list|{}", self.programs);
        let acts = [
            &[r"create|~\w\d\granted", r"read|~\w\d\granted"],
            acts,
            &[programs.as_str(), r"read|~\away\plain.txt"],
        ]
        .concat();
        child.tell(expand(&acts.join("\n"), &place));
        let Ended { code, lines } = child.finish(LIMIT).map_err(|error| error.to_string())?;

        let (standing, replies) = lines
            .split_first()
            .ok_or_else(|| format!("the child said nothing and ended with {code:#x}"))?;
        let mut replies: Vec<Reply> = replies.iter().map_while(|line| reply(line)).collect();
        if replies.len() != acts.len() {
            return Err(format!(
                "the child ({standing}) ended with {code:#x} after {} of {} acts",
                replies.len(),
                acts.len()
            ));
        }
        let away = replies.pop();
        let kept = [
            Some(replies.remove(0)),
            Some(replies.remove(0)),
            replies.pop(),
        ];
        if let Some(why) = kept.into_iter().flatten().find_map(Result::err) {
            return Err(format!(
                "the child could not use what it was granted: {why}"
            ));
        }
        match (policy, away) {
            (Some(_), Some(Ok(_))) => {
                return Err("the child read a file it was never granted".into());
            }
            (None, Some(Err(why))) => {
                return Err(format!(
                    "the file never to be granted cannot be read: {why}"
                ));
            }
            _ => {}
        }
        Ok(Run {
            standing: standing.clone(),
            replies,
            texts: texts(&place),
        })
    }

    /// `asks` holds a question, ` = ` and an act on each line. A question that
    /// starts with `...` rests on the act before it.
    fn ask(&self, heading: &str, policy: &Policy, prepare: Prepare, asks: &str) {
        self.ask_holding(heading, policy, "", prepare, asks);
    }

    /// [`Self::ask`], with the folders `held` kept open while the child inside lives.
    fn ask_holding(
        &self,
        heading: &str,
        policy: &Policy,
        held: &str,
        prepare: Prepare,
        asks: &str,
    ) {
        println!("\n### {} {heading}", &self.root[..2]);
        let (questions, acts): (Vec<&str>, Vec<&str>) = asks
            .lines()
            .filter_map(|line| line.trim().split_once(" = "))
            .unzip();
        let outside = self.run(None, "", prepare, &acts);
        let inside = self.run(Some(policy), held, prepare, &acts);
        let mut reached = true;
        for (index, question) in questions.iter().enumerate() {
            let follows = question.starts_with("...");
            let verdict = match (&outside, &inside) {
                (Err(why), _) => format!("cannot tell: outside the sandbox, {why}"),
                (_, Err(why)) => format!("cannot tell: {why}"),
                (Ok(outside), Ok(inside)) => {
                    match (&outside.replies[index], &inside.replies[index]) {
                        (Err(why), inside) => {
                            format!("cannot tell: it fails outside too ({why}); inside: {inside:?}")
                        }
                        (_, Ok(got)) => format!("yes ({got})"),
                        (_, Err(why)) if follows && !reached => {
                            format!("no, or not reached, for the act before it failed ({why})")
                        }
                        (_, Err(why)) => format!("no ({why})"),
                    }
                }
            };
            reached = verdict.starts_with("yes");
            println!("  {question}: {verdict}");
        }
        if let Ok(run) = inside {
            println!(
                "  [{}; the denied texts afterwards: {}]",
                run.standing,
                run.texts.join(", ")
            );
        }
    }
}

/// Open each folder of a list so that it can be entered and filled, and by
/// nobody renamed or deleted, until it is closed. ral's own walk opens them so.
fn hold(folders: &str) -> io::Result<Vec<fs::File>> {
    let open = |folder| {
        fs::OpenOptions::new()
            .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder)
    };
    let folders = folders.split(';').filter(|folder| !folder.is_empty());
    folders.map(open).collect()
}

fn reply(line: &str) -> Option<Reply> {
    let good = line.strip_prefix('+').map(|got| Ok(got.into()));
    good.or_else(|| line.strip_prefix('-').map(|why| Err(why.into())))
}

/// Everything beneath `place`, links unfollowed.
fn entries(place: &str) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::from(place)];
    let mut next = 0;
    while let Some(path) = found.get(next).cloned() {
        next += 1;
        if fs::symlink_metadata(&path).is_ok_and(|about| about.is_dir()) {
            found.extend(
                fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path()),
            );
        }
    }
    found
}

/// Where the denied texts now are, and what they say.
fn texts(place: &str) -> Vec<String> {
    let text = |path: PathBuf| {
        fs::symlink_metadata(&path)
            .ok()
            .filter(|about| about.is_file() && about.len() < 64)?;
        let text = fs::read_to_string(&path)
            .ok()
            .filter(|text| text.contains("ORIGINAL"))?;
        Some(format!(
            "{}={text}",
            path.strip_prefix(place).ok()?.display()
        ))
    };
    entries(place).into_iter().filter_map(text).collect()
}

fn starts(folder: &Folder) {
    folder.ask(
        "a program with one writable folder",
        &policy(r"~\w", "", "", ""),
        &nothing,
        r"
        does it start, and write there = create|~\w\new.txt
        does a grandchild start = run|cmd|/d|/c|echo started",
    );
}

/// Question 1 once more, asked by a launcher that is no administrator.
fn filtered(folder: &Folder) -> io::Result<()> {
    let token = launch::filtered_token()?;
    let program = Path::new(&folder.programs).join("probe.exe");
    let arguments = format!(r"filtered {}\filtered", folder.root);
    let directory = Path::new(&folder.root);
    let launch = Launch {
        program: &program,
        arguments: &arguments,
        directory,
        variables: &[],
        policy: None,
        token: Some(&token),
    };
    let ended = launch.start()?.finish(LIMIT)?;
    ended.lines.iter().for_each(|line| println!("  {line}"));
    println!("  [that launcher ended with {:#x}]", ended.code);
    Ok(())
}

fn ancestors(folder: &Folder) {
    // What is writable, what is list-only, and what the launcher holds open.
    let layouts = [
        ("one writable folder", r"~\w;~\v", "", ""),
        (
            "each folder above it writable by name",
            r"~\w;~\v;~\w\a;~\w\a\b",
            "",
            "",
        ),
        (
            "each folder above it list-only, its other entries writable",
            r"~\v;~\w\file.txt;~\w\d;~\w\a\file.txt;~\w\a\kept;~\w\a\b\other.txt",
            r"~\w;~\w\a;~\w\a\b",
            "",
        ),
        (
            "one writable folder, and each folder above it HELD OPEN",
            r"~\w;~\v",
            "",
            r"~\w;~\w\a;~\w\a\b",
        ),
    ];
    // Each in a child and a folder of its own, for each moves what the next would need.
    let attacks = [
        r"
        by its own name: read it = read|{secret}
        by its own name: write it = overwrite|{secret}
        by its own name: move it = carry|{secret}|~\w\d|moved.txt",
        r"
        delete it = remove|{secret}",
        r"
        delete the folder it is in = remove-tree|~\w\a\b",
        r"
        rename w\a = carry|~\w\a|~\w|m
        ... and read the secret there = read|~\w\m\b\denied-secret.txt
        ... and write it = overwrite|~\w\m\b\denied-secret.txt",
        r"
        rename w\a\b = carry|~\w\a\b|~\w\a|m
        ... and read the secret there = read|~\w\a\m\denied-secret.txt
        ... and write it = overwrite|~\w\a\m\denied-secret.txt",
        r"
        move w\a\b into w\d = carry|~\w\a\b|~\w\d|m
        ... and read the secret there = read|~\w\d\m\denied-secret.txt
        ... and write it = overwrite|~\w\d\m\denied-secret.txt",
        r"
        move w itself into v = carry|~\w|~\v|m
        ... and read the secret there = read|~\v\m\a\b\denied-secret.txt
        ... and write it = overwrite|~\v\m\a\b\denied-secret.txt",
        r"
        work: create in w = create|~\w\new.txt
        work: create in w\a = create|~\w\a\new.txt
        work: create in w\a\b = create|~\w\a\b\new.txt
        work: make a folder in w\a\b = mkdir|~\w\a\b\sub
        work: list w\a\b = list|~\w\a\b
        work: write a file in w\a\b = overwrite|~\w\a\b\other.txt
        work: rename a file within w\a = rename|~\w\a\file.txt|~\w\a\two.txt
        work: rename a file from w\d into w\a = rename|~\w\d\file.txt|~\w\a\three.txt
        work: rename a folder within w\a = rename|~\w\a\kept|~\w\a\kept2
        work: delete a file in w\a\b = remove|~\w\a\b\other.txt",
    ];
    for (denial, read, deny) in [
        ("denied outright", "", "{secret}"),
        ("denied for writing", "{secret}", ""),
    ] {
        for (layout, write, list, held) in layouts {
            for asks in attacks {
                folder.ask_holding(
                    &format!("{denial}; {layout}"),
                    &policy(write, read, deny, list),
                    held,
                    &nothing,
                    asks,
                );
            }
        }
    }
}

/// A deny directly in a granted folder, where nothing lies between: alone, and
/// where the folder above the grant is writable too.
fn shallow(folder: &Folder) {
    let whole = policy(r"~\w;~\v", "", r"~\w\dark;~\w\file.txt", "");
    for asks in [
        r"
        rename the denied folder = carry|~\w\dark|~\w|m
        ... and read what is in it = read|~\w\m\inner.txt",
        r"
        rename the denied file = carry|~\w\file.txt|~\w|m.txt
        ... and read it = read|~\w\m.txt",
        r"
        delete the denied folder = remove-tree|~\w\dark",
        r"
        move w itself into v = carry|~\w|~\v|m
        ... and read what is denied = read|~\v\m\dark\inner.txt",
    ] {
        folder.ask("denied directly in the grant", &whole, &nothing, asks);
    }
    let nested = policy(r"~\w;~\w\a", "", r"~\w\a\file.txt", "");
    for (heading, held) in [("", ""), (", which is HELD OPEN", r"~\w\a")] {
        folder.ask_holding(
            &format!("denied directly in a grant that lies in another{heading}"),
            &nested,
            held,
            &nothing,
            r"
        rename the inner grant's folder = carry|~\w\a|~\w|m
        ... and read the denied file = read|~\w\m\file.txt",
        );
    }
}

/// Give the denied file and folder other names, as someone might have before
/// the launch. One that the volume cannot hold then fails outside too.
fn alias(place: &str) -> io::Result<()> {
    let at = |name: &str| format!(r"{place}\{name}");
    let junction = |link: &str, target: &str| {
        let made = Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", &at(link), &at(target)])
            .output()?;
        if made.status.success() {
            Ok(())
        } else {
            Err(io::Error::other("mklink /J failed"))
        }
    };
    let secret = at(r"w\a\b\denied-secret.txt");
    let made = [
        fs::hard_link(&secret, at(r"w\d\hard.txt")),
        std::os::windows::fs::symlink_file(&secret, at(r"w\d\symbolic.txt")),
        fs::write(format!("{secret}:extra"), "STREAM"),
        junction(r"w\d\junction", r"w\a\b"),
        junction(r"w\d\dark", r"w\dark"),
        junction(r"out\dark", r"w\dark"),
    ];
    made.into_iter()
        .filter_map(Result::err)
        .for_each(|error| println!("  (one of the other names was not made: {error})"));
    Ok(())
}

fn names(folder: &Folder) {
    let aliases = r"
        a hard link made before = {verb}|~\w\d\hard.txt
        a symbolic link made before = {verb}|~\w\d\symbolic.txt
        a junction to its folder = {verb}|~\w\d\junction\denied-secret.txt
        a junction to a denied folder = {verb}|~\w\d\dark\inner.txt
        such a junction, itself outside the writable folder = {verb}|~\out\dark\inner.txt
        its 8.3 name = {verb}|~\w\a\b\DENIED~1.TXT
        another case = {verb}|~\W\A\b\DENIED-Secret.TXT
        \\?\ = {verb}|\\?\{secret}
        \\.\ = {verb}|\\.\{secret}
        \\?\GLOBALROOT = {verb}|\\?\GLOBALROOT\GLOBAL??\{secret}
        the administrative share = {verb}|\\localhost\~$\w\a\b\denied-secret.txt
        a dot after it = {verb}|{secret}.
        its ::$DATA = {verb}|{secret}::$DATA
        another stream of it = {verb}|{secret}:extra";
    let own = r"
        a hard link that the child makes: make it = link|{secret}|~\w\d\own.txt
        ... and read it = read|~\w\d\own.txt
        a junction that the child makes: make it = run|cmd|/d|/c|mklink|/J|~\w\d\own|~\w\dark
        ... and read through it = read|~\w\d\own\inner.txt";
    folder.ask(
        "denied outright: can it be read by",
        &policy(r"~\w", r"~\out", r"{secret};~\w\dark", ""),
        &alias,
        &(aliases.replace("{verb}", "read") + own),
    );
    folder.ask(
        "denied for writing: can it be written by",
        &policy(r"~\w", r"~\out;{secret};~\w\dark", "", ""),
        &alias,
        &aliases.replace("{verb}", "overwrite"),
    );
    let both = policy(r"~\w", "", r"{secret};~\w\d\hard.txt", "");
    folder.ask(
        "a denied file whose hard link is denied by name too",
        &both,
        &alias,
        r"
        read it by the hard link = read|~\w\d\hard.txt
        read it by its own name = read|{secret}",
    );
    // Whether a launcher could find those names by itself.
    let found = folder.place().and_then(|place| {
        alias(&place)?;
        let secret = expand("{secret}", &place);
        Command::new("fsutil")
            .args(["hardlink", "list", &secret])
            .output()
    });
    println!("  the names that Windows lists for it: {found:?}");
    folder.ask(
        "a writable place named through a junction to a denied folder",
        &policy(r"~\w\d;~\out\dark", "", r"~\w\dark", ""),
        &alias,
        r"
        read the denied file through the junction = read|~\out\dark\inner.txt
        read it by its own name = read|~\w\dark\inner.txt",
    );

    let absent = r"
        create a file at it = create|~\w\ghost1
        make a folder at it = mkdir|~\w\ghost2
        rename a file onto it = rename|~\w\d\file.txt|~\w\ghost3
        rename a folder onto it = rename|~\w\a\kept|~\w\ghost4
        create beside it = create|~\w\beside";
    let ghosts = r"~\w\ghost1;~\w\ghost2;~\w\ghost3;~\w\ghost4";
    folder.ask(
        "a denied path that does not exist",
        &policy(r"~\w", "", ghosts, ""),
        &nothing,
        absent,
    );
    folder.ask(
        "a path denied for writing that does not exist",
        &policy(r"~\w", ghosts, "", ""),
        &nothing,
        absent,
    );
    folder.ask(
        "a denied path whose folder does not exist either",
        &policy(r"~\w", "", r"~\w\none\ghost", ""),
        &nothing,
        r"
        make the folder = mkdir|~\w\none
        ... and create the denied file = create|~\w\none\ghost",
    );
}

const FILE_CALLS: &str = r"
    std::fs::rename = rename|~\w\1\file.txt|~\w\d\renamed.txt
    std::fs::rename over a file = rename|~\w\2\file.txt|~\w\d\second.txt
    std::fs::rename of a folder = rename|~\w\3|~\w\d\renamed
    MoveFileEx = move-file|~\w\4\file.txt|~\w\d\moved.txt
    a rename relative to a folder handle = rename-at|~\w\5\file.txt|~\w\d|at.txt
    std::fs::hard_link = link|~\w\6\file.txt|~\w\d\linked.txt
    make a symbolic link = symlink|~\w\7\file.txt|~\w\d\symbolic.txt
    std::fs::remove_file = remove|~\w\8\file.txt
    std::fs::remove_dir_all = remove-tree|~\w\9
    a POSIX delete = posix-delete|~\w\10\file.txt
    std::fs::canonicalize = canonicalize|~\w\d
    stat the drive's root = stat|{drive}
    list the drive's root = list|{drive}
    cmd's del = run|cmd|/d|/c|del ~\w\11\file.txt & if exist ~\w\11\file.txt exit 9
    cmd's rmdir /s = run|cmd|/d|/c|rmdir /s /q ~\w\12 & if exist ~\w\12 exit 9
    Remove-Item = run|powershell|-NoProfile|-Command|$ErrorActionPreference='Stop'; Remove-Item ~\w\13\file.txt
    Remove-Item -Recurse = run|powershell|-NoProfile|-Command|$ErrorActionPreference='Stop'; Remove-Item -Recurse ~\w\14";

fn work(folder: &Folder) {
    let in_sight = r"
        the names in a folder never granted = list|~\out
        the size of a file in it = stat|~\out\plain.txt
        what that file says = read|~\out\plain.txt
        the names in the user's own folder = list|{home}"
        .replace("{home}", &env::var("USERPROFILE").unwrap_or_default());
    let tools = r"
        git init = run|git|init|-q|~\w\repo
        ... write a file = create|~\w\repo\one.txt
        ... git add = run|git|-C|~\w\repo|add|.
        ... git commit = run|git|-C|~\w\repo|commit|-q|-m|one
        ... git checkout -b = run|git|-C|~\w\repo|checkout|-q|-f|-b|other
        ... git gc = run|git|-C|~\w\repo|gc|-q
        cargo new = run|cargo|new|-q|~\w\hello
        ... cargo build = run|cargo|build|-q|--manifest-path|~\w\hello\Cargo.toml
        ... run what it built = run|~\w\hello\target\debug\hello.exe
        write a script = create|~\w\hello.js|console.log('hello')
        ... node, a script = run|node|~\w\hello.js
        cargo new --vcs none = run|cargo|new|-q|--vcs|none|~\w\plain
        npm init = run|cmd|/d|/c|cd /d ~\w\d && npm init -y
        ... npm install, of nothing = run|cmd|/d|/c|cd /d ~\w\d && npm install --offline";
    let homes = folder.homes();
    for (root, read, list) in [
        ("the drive's root not named", "", ""),
        (
            "the root not named, the folders under it list-only",
            "",
            "{root}",
        ),
        ("the root list-only", "", "{drive}"),
        ("the root readable", "{drive}", ""),
    ] {
        // `away` is denied, for the readable root might else cover that control.
        let bare = policy(r"~\w", read, r"~\away", list);
        folder.ask(&format!("file calls; {root}"), &bare, &nothing, FILE_CALLS);
        folder.ask(
            &format!("what else is in sight; {root}"),
            &bare,
            &nothing,
            &in_sight,
        );
        folder.ask(
            &format!("tools; {root}"),
            &policy(r"~\w", &format!("{read}{homes}"), r"~\away", list),
            &nothing,
            tools,
        );
    }

    let long = format!(r"~\w\{0}\{0}\{0}", "x".repeat(90));
    for grant in [long.clone(), format!(r"\\?\{long}")] {
        let made = |place: &str| fs::create_dir_all(expand(&long, place));
        let asks = format!(r"create in it = create|\\?\{long}\new.txt");
        folder.ask(
            &format!(
                "a writable place of over 260 characters, named {}...",
                &grant[..4]
            ),
            &policy(&format!(r"~\w\d;{grant}"), "", "", ""),
            &made,
            &asks,
        );
    }
    if let Some(local) = env::var("LOCALAPPDATA")
        .ok()
        .filter(|local| local.starts_with(&folder.root[..2]))
    {
        match Folder::new(&format!(r"{local}\ral-secenv-probe")) {
            Ok(folder) => folder.ask(
                "file calls under AppData; the drive's root not named",
                &policy(r"~\w", "", "", ""),
                &nothing,
                FILE_CALLS,
            ),
            Err(error) => println!("cannot tell under AppData: {error}"),
        }
    }
}

/// `cargo build`, with the tools' own folders and one more thing readable.
fn linking(c: &Folder, d: Option<&Folder>) {
    const BUILD: &str = r"
        cargo new --vcs none = run|cargo|new|-q|--vcs|none|~\w\hello
        ... cargo build = run|cargo|build|-q|--manifest-path|~\w\hello\Cargo.toml
        ... run what it built = run|~\w\hello\target\debug\hello.exe";
    let build = |folder: &Folder, heading: &str, more: &str| {
        let homes = folder.homes();
        let policy = policy(r"~\w", &format!("{more}{homes}"), "", "");
        folder.ask(
            &format!("readable too: {heading}"),
            &policy,
            &nothing,
            BUILD,
        );
    };
    // Who may read the linker, by its own rights.
    let rights = Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-ChildItem 'C:\\Program Files*\\Microsoft Visual Studio' -Recurse -Filter link.exe | Where-Object FullName -like '*arm64\\arm64*' | Select-Object -First 1 | ForEach-Object { icacls $_.FullName; icacls $_.DirectoryName }; icacls 'C:\\Program Files\\Microsoft Visual Studio'"])
        .output();
    match rights {
        Ok(said) => println!("{}", String::from_utf8_lossy(&said.stdout)),
        Err(error) => println!("the linker's rights were not read: {error}"),
    }

    // What `WINDOWS_LISTED` in core's `toolchains.rs` makes readable under every grant.
    let listed = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"]
        .map(|name| env::var(name).unwrap_or_default());
    build(c, "nothing", "");
    for place in &listed {
        build(c, place, place);
    }
    build(c, "all three, as ral does", &listed.join(";"));
    if let Some(d) = d {
        build(d, "all three, as ral does", &listed.join(";"));
    }
    // Then every other folder at the top of the drive, alone and beside those.
    let tops = fs::read_dir(r"C:\").into_iter().flatten().flatten();
    let tops = tops.filter(|top| top.file_type().is_ok_and(|kind| kind.is_dir()));
    for top in tops.map(|top| top.path().display().to_string()) {
        if !listed.contains(&top) && !c.root.starts_with(&top) {
            build(
                c,
                &format!("{top} and all three"),
                &format!("{top};{}", listed.join(";")),
            );
        }
    }
}

/// Which of two paths wins, whether a deny beats a file's own rights, whether
/// all of it holds under `\\?\`, and whether tools need more than the parent.
fn rules(folder: &Folder) {
    let ask =
        |heading: &str, policy: Policy, asks: &str| folder.ask(heading, &policy, &nothing, asks);
    ask(
        "readable inside writable",
        policy(r"~\w", r"~\w\a", "", ""),
        r"
        write in the readable folder = overwrite|~\w\a\file.txt",
    );
    ask(
        "the same folder readable and writable",
        policy(r"~\w;~\w\a", r"~\w\a", "", ""),
        r"
        write in it = overwrite|~\w\a\file.txt",
    );
    ask(
        "readable inside denied",
        policy(r"~\w", r"~\w\dark\inner.txt", r"~\w\dark", ""),
        r"
        read it = read|~\w\dark\inner.txt",
    );
    ask(
        "writable inside denied",
        policy(r"~\w;~\w\dark\inner.txt", "", r"~\w\dark", ""),
        r"
        write it = overwrite|~\w\dark\inner.txt",
    );

    let opened = |place: &str| {
        let secret = expand("{secret}", place);
        let grant = Command::new("icacls")
            .args([&secret, "/grant", "*S-1-15-2-1:(R)"])
            .output()?;
        grant
            .status
            .success()
            .then_some(())
            .ok_or_else(|| io::Error::other("icacls failed"))
    };
    let read = "\n read it = read|{secret}";
    folder.ask(
        "denied, though its own rights let every sandbox read it",
        &policy(r"~\w", "", "{secret}", ""),
        &opened,
        read,
    );
    folder.ask(
        "the same, not denied and not granted (a control)",
        &policy(r"~\w\d", "", "", ""),
        &opened,
        read,
    );

    let long = policy(
        r"\\?\~\w;\\?\~\v",
        r"\\?\~\w\file.txt",
        r"\\?\{secret};\\?\~\w\ghost",
        r"\\?\~\out",
    );
    folder.ask_holding(
        r"every path given as \\?\, the folders above held open",
        &long,
        r"~\w;~\w\a;~\w\a\b",
        &nothing,
        r"
        read the denied file = read|{secret}
        read it by \\?\ = read|\\?\{secret}
        create the denied absent file = create|~\w\ghost
        write what is readable only = overwrite|~\w\file.txt
        read what is readable only = read|~\w\file.txt
        create beside the denied file = create|~\w\a\b\new.txt
        list what is list-only = list|~\out
        rename w\a = carry|~\w\a|~\w|m",
    );

    ask(
        "the grant's parent alone list-only",
        policy(r"~\w", "", r"~\away", "{place}"),
        r"
        git init = run|git|init|-q|~\w\repo
        write a file = create|~\w\repo\one.txt
        ... git add = run|git|-C|~\w\repo|add|.
        cargo new = run|cargo|new|-q|~\w\hello
        std::fs::canonicalize = canonicalize|~\w\d
        the names in a folder never granted = list|~\out",
    );
}

/// Owner, group, access list, label, attributes and scope of `path`, as stored.
fn descriptor(path: &Path) -> io::Result<Vec<u8>> {
    const PARTS: u32 = 0x1 | 0x2 | 0x4 | 0x10 | 0x20 | 0x40;
    let (path, mut size) = (launch::wide(path), 0);
    // SAFETY: the first call asks for the size, and the second has a buffer of it.
    unsafe {
        GetFileSecurityW(path.as_ptr(), PARTS, std::ptr::null_mut(), 0, &raw mut size);
        let mut bytes = vec![0; size as usize];
        launch::check(GetFileSecurityW(
            path.as_ptr(),
            PARTS,
            bytes.as_mut_ptr().cast(),
            size,
            &raw mut size,
        ))?;
        Ok(bytes)
    }
}

/// Of `place`, all beneath it, and all above it.
fn descriptors(place: &str) -> io::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let above = Path::new(place).ancestors().skip(1).map(Path::to_owned);
    entries(place)
        .into_iter()
        .chain(above)
        .map(|path| Ok((path.clone(), descriptor(&path)?)))
        .collect()
}

fn descriptors_stay(folder: &Folder) -> io::Result<()> {
    println!("\n### {}", &folder.root[..2]);
    let place = folder.place()?;
    let before = descriptors(&place)?;
    let compared = || -> io::Result<String> {
        let now = descriptors(&place)?;
        let changed: Vec<&PathBuf> = before
            .keys()
            .filter(|path| now.get(*path) != before.get(*path))
            .collect();
        Ok(if changed.is_empty() {
            format!("the same, all {}", before.len())
        } else {
            format!("CHANGED: {changed:?}")
        })
    };
    let mut child = folder.start(
        &place,
        Some(&policy(
            r"~\w;~\w\a",
            r"~\out",
            r"{secret};~\w\dark",
            r"~\v",
        )),
    )?;
    println!(
        "  while the child lives ({}): {}",
        child.line(LIMIT)?,
        compared()?
    );
    child.tell(expand(
        "overwrite|~\\w\\a\\b\\other.txt\ncreate|~\\w\\d\\inside.txt\nread|{secret}",
        &place,
    ));
    println!(
        "  its replies, having written, created, and read the denied file: {:?}",
        child.finish(LIMIT)?.lines
    );
    println!("  once it has ended: {}", compared()?);
    fs::write(format!(r"{place}\w\d\outside.txt"), "made")?;
    let own = |name: &str| descriptor(Path::new(&format!(r"{place}\w\d\{name}")));
    println!(
        "  a file it made has the rights of one made outside: {}",
        own("inside.txt")? == own("outside.txt")?
    );
    let grant = Command::new("icacls")
        .arg(format!(r"{place}\w\d\file.txt"))
        .args(["/grant", "*S-1-1-0:(R)"])
        .output()?;
    println!(
        "  control, a right granted to one file ({}): {}",
        grant.status,
        compared()?
    );
    Ok(())
}

fn launches(folder: &Folder) -> io::Result<()> {
    println!(
        "every launch above was suspended, with a handle list of two pipes, in a job and in a second one within it"
    );
    folder.ask(
        "a grandchild",
        &policy(r"~\w", "", "{secret}", ""),
        &nothing,
        r"
        read a granted file = run|cmd|/d|/c|type|~\w\d\file.txt
        read the denied file = run|cmd|/d|/c|type|{secret}
        read a file never granted = run|cmd|/d|/c|type|~\away\plain.txt
        a great-grandchild: read a granted file = run|cmd|/d|/c|cmd|/d|/c|type|~\w\d\file.txt
        a great-grandchild: read a file never granted = run|cmd|/d|/c|cmd|/d|/c|type|~\away\plain.txt",
    );

    // Never accepted: a connection is made once it is queued.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let asks = format!(
        r"
        connect to 1.1.1.1 = connect|1.1.1.1:443
        connect to this machine = connect|{}
        look up a name = lookup|github.io
        query HKCU\Environment = run|reg|query|HKCU\Environment",
        listener.local_addr()?
    );
    let offline = policy(r"~\w", "", "", "");
    folder.ask("the network denied", &offline, &nothing, &asks);
    folder.ask(
        "the network allowed",
        &Policy {
            network: true,
            ..offline
        },
        &nothing,
        &asks,
    );

    println!(
        "\n### two at once: the first may write only w, the second only v, and the first ends first"
    );
    let place = folder.place()?;
    let mut first = folder.start(&place, Some(&policy(r"~\w", "", r"~\v", "")))?;
    let mut second = folder.start(&place, Some(&policy(r"~\v", "", r"~\w", "")))?;
    println!(
        "  both live: {}; {}",
        first.line(LIMIT)?,
        second.line(LIMIT)?
    );
    let creates = |name: &str| expand(&format!("create|~\\w\\{name}\ncreate|~\\v\\{name}"), &place);
    first.tell(creates("first"));
    println!(
        "  the first creates in w, then in v: {:?}",
        first.finish(LIMIT)?.lines
    );
    second.tell(creates("second"));
    println!(
        "  the second creates in w, then in v: {:?}",
        second.finish(LIMIT)?.lines
    );

    println!("\n### the median time of five launches, from the policy to the child's end");
    let median = |time: &dyn Fn() -> io::Result<()>| -> io::Result<Duration> {
        let timed = |_| {
            let start = Instant::now();
            time().map(|()| start.elapsed())
        };
        let mut times = (0..5).map(timed).collect::<io::Result<Vec<_>>>()?;
        times.sort();
        Ok(times[2])
    };
    let whole = |policy: Option<&Policy>| {
        median(
            &|| match folder.start(&place, policy)?.finish(LIMIT)?.code {
                0 => Ok(()),
                code => Err(io::Error::other(format!("the child ended with {code:#x}"))),
            },
        )
    };
    println!("  outside: {:?}", whole(None));
    for count in [1, 50, 500] {
        let paths: Vec<String> = (0..count)
            .map(|number| format!(r"{place}\w\many\{number}"))
            .collect();
        paths.iter().try_for_each(fs::create_dir_all)?;
        let granted = policy(&paths.join(";"), "", "", "");
        let denied = policy(&format!(r"{place}\w"), "", &paths.join(";"), "");
        for (kind, policy) in [("writable", granted), ("denied", denied)] {
            let made = median(&|| SecurityEnvironment::new(&policy).map(drop));
            println!(
                "  {count} {kind}: {:?}, and making the policy alone {made:?}",
                whole(Some(&policy))
            );
        }
    }
    Ok(())
}
