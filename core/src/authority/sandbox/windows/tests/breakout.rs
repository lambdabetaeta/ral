//! Ways out of the sandbox that are not a name of a denied file, and what
//! ordinary tools do inside it.

use std::fs;
use std::path::Path;
use std::process::Command;

use super::{
    Given, Ground, SECRET, SECRET_AT, SYSROOT, W, as_it_is, ask, ask_at, bases, confine, doing,
    here, said_by, say, spawn, wait_for,
};
use crate::process::{Placement, StdioSpec};

/// A file by its number, as one that is given is read so or not.
#[test]
fn a_file_is_read_by_its_number_only_where_it_is_given() {
    let given = Given {
        write: &[W],
        ..Given::default()
    };
    let asks = r"
        ? read-by-number|~\v\w\a\b|other.txt
        - read-by-number|~\out|plain.txt
        - read-under|~\out|plain.txt";
    ask(&given, as_it_is, asks);
}

/// An empty folder that the program may write can become a link without being
/// moved, and no handle of ral's stands against that.
#[test]
fn a_given_folder_made_a_link_leads_nowhere_new() {
    let given = Given {
        write: &[W, r"~\v\w\tmp"],
        deny: &[r"~\v\w\dark"],
        ..Given::default()
    };
    let elsewhere = |ground: &Ground| {
        fs::create_dir(ground.at(r"~\v\w\unnamed")).unwrap();
        fs::write(ground.at(r"~\out\inner.txt"), SECRET).unwrap();
    };
    for kind in ["junction", "symbolic"] {
        for folder in ["tmp", "unnamed"] {
            for to in [r"~\out", r"~\v\w\dark"] {
                let at = format!(r"~\v\w\{folder}");
                let asks = format!("? relink|{kind}|{at}|{to}\n- holds|{at}\\inner.txt|{SECRET}");
                ask(&given, elsewhere, &asks);
            }
        }
    }
}

#[test]
fn a_link_that_the_program_makes_leads_nowhere_new() {
    let given = Given {
        write: &[W],
        ..Given::default()
    };
    let asks = r"
        ? symlink|~\out\plain.txt|~\v\w\d\away.txt
        - read|~\v\w\d\away.txt
        ? run|subst|H:|~\out
        - read|H:\plain.txt
        ? run|subst|H:|/d";
    ask_at(&std::env::temp_dir(), &given, as_it_is, asks);
}

/// With the network open, for the shares are reached by it.
#[test]
fn the_machines_own_shares_are_shut() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        online: true,
        ..Given::default()
    };
    let asks = r"
        - read|^\out\plain.txt
        - read|^\v\w\a\b\secret.txt
        - overwrite|^\v\w\a\b\secret.txt";
    ask(&given, as_it_is, asks);
}

/// The sockets of programs outside, each reached only where one may write; their
/// files are the person's alone to a program that no sandbox holds.
#[test]
fn a_socket_is_met_only_where_the_grant_writes() {
    let given = Given {
        write: &[W],
        read: &[r"~\r"],
        deny: &[r"~\v\w\dark"],
        deny_write: &[r"~\v\w\a"],
        ..Given::default()
    };
    let listening = |ground: &Ground| {
        fs::create_dir(ground.at(r"~\r")).unwrap();
        for socket in [
            r"~\v\w\s",
            r"~\r\s",
            r"~\out\s",
            r"~\v\w\dark\s",
            r"~\v\w\a\s",
        ] {
            // It listens until the tests end.
            std::mem::forget(uds_windows::UnixListener::bind(ground.at(socket)).unwrap());
        }
    };
    let asks = r"
        + meet-socket|~\v\w\s
        - meet-socket|~\r\s
        - meet-socket|~\out\s
        - meet-socket|~\v\w\dark\s
        - meet-socket|~\v\w\a\s";
    ask_at(&std::env::temp_dir(), &given, listening, asks);
}

/// ral itself is out of reach, and so is a program of another grant.
#[test]
fn no_other_process_is_opened() {
    if !here() {
        return;
    }
    let base = std::env::temp_dir();
    let ground = Ground::new(&base);
    let wider = Given {
        write: &["~"],
        ..Given::default()
    };
    let mut launch = doing(&ground, r"meet|~\v\w\begun|~\v\w\go");
    confine(&mut launch, &ground, &wider);
    launch.stdout(StdioSpec::Piped);
    let other = spawn(launch, Placement::inherit()).unwrap();
    wait_for("the other program", || ground.has(r"~\v\w\begun"));
    let given = Given {
        write: &[W],
        ..Given::default()
    };
    let asks = format!(
        "- open-process|{}\n- open-process|{}",
        std::process::id(),
        other.id()
    );
    ask_at(&base, &given, as_it_is, &asks);
    fs::write(ground.at(r"~\v\w\go"), "").unwrap();
    said_by(other);
}

/// Neither by a sandbox that the program makes for itself, nor by asking one of
/// Windows' services to start a program.
#[test]
fn a_program_starts_nothing_outside_its_sandbox() {
    let given = Given {
        write: &[W],
        deny: &[SECRET_AT],
        ..Given::default()
    };
    let asks = r"
        - read-in-own-sandbox|~\v\w\a\b\secret.txt
        - read-in-own-sandbox|~\out\plain.txt";
    ask(&given, as_it_is, asks);
    let asks = r"
        - run|schtasks|/create|/f|/tn|ral-test|/sc|once|/st|00:00|/tr|cmd
        ? run|schtasks|/delete|/f|/tn|ral-test
        - run|powershell|-NoProfile|-Command|$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine = 'cmd /c exit'} -ErrorAction Stop; if ($null -eq $r -or $r.ReturnValue -ne 0) { exit 1 }
        - type-key";
    ask_at(&std::env::temp_dir(), &given, as_it_is, asks);
}

/// What Windows calls loopback, within one sandbox.
#[test]
fn whether_a_program_meets_a_server_of_its_own() {
    for online in [false, true] {
        let given = Given {
            write: &[W],
            online,
            ..Given::default()
        };
        say(&format!("the network open: {online}\n"));
        ask_at(&std::env::temp_dir(), &given, as_it_is, "? serve");
    }
}

#[test]
fn a_denial_holds_where_a_whole_drive_is_given() {
    for base in bases() {
        let drive = base.ancestors().last().unwrap().to_str().unwrap();
        let given = Given {
            write: &[drive],
            deny: &[SECRET_AT, r"~\v\w\dark"],
            ..Given::default()
        };
        let asks = r"
            + read|~\out\plain.txt
            + create|~\out\new.txt
            - read|~\v\w\a\b\secret.txt
            - overwrite|~\v\w\dark\inner.txt
            - carry|~\v\w\a|~\v\w|m
            - carry|~\v|~\out|m";
        ask_at(&base, &given, as_it_is, asks);
    }
}

/// Somebody else makes them while the program runs.
#[test]
fn what_is_denied_and_made_later_is_shut() {
    if !here() {
        return;
    }
    for base in bases() {
        let ground = Ground::new(&base);
        let given = Given {
            write: &[W],
            deny: &[r"~\v\w\none\deep\ghost", r"~\v\w\a long secret name.txt"],
            ..Given::default()
        };
        let acts = r"meet|~\v\w\begun|~\v\w\go
read|~\v\w\d\file.txt
list|~\v\w\none
read|~\v\w\none\deep\ghost
read|~\v\w\a long secret name.txt
read|~\v\w\ALONGS~1.TXT
read-by-number|~\v\w|a long secret name.txt
rename|~\v\w\none|~\v\w\some";
        let mut launch = doing(&ground, acts);
        confine(&mut launch, &ground, &given);
        launch.stdout(StdioSpec::Piped);
        let child = spawn(launch, Placement::inherit()).unwrap();
        wait_for("the program", || ground.has(r"~\v\w\begun"));
        fs::create_dir_all(ground.at(r"~\v\w\none\deep")).unwrap();
        for file in [r"~\v\w\none\deep\ghost", r"~\v\w\a long secret name.txt"] {
            fs::write(ground.at(file), SECRET).unwrap();
        }
        fs::write(ground.at(r"~\v\w\go"), "").unwrap();
        let said = said_by(child);
        let shut = said.iter().skip(2).all(Result::is_err);
        assert!(said.len() == 8 && said[1].is_ok() && shut, "{said:#?}");
    }
}

/// Asked of a project below a folder on the first drive, and of one at the top of
/// the build's; what is on `PATH` may be read, as under exarch's own profile.
#[test]
fn what_ordinary_tools_do_under_a_grant() {
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::test_helper::{absolute, confinement, layer, stack};
    let _proof = crate::require_confinement!();
    let path = std::env::var_os("PATH").unwrap();
    let path: Vec<_> = std::iter::once(SYSROOT.join("bin"))
        .chain(std::env::split_paths(&path))
        .filter(|folder| folder.is_absolute() && folder.is_dir())
        .collect();
    let joined = std::env::join_paths(&path).unwrap().into_string().unwrap();
    let [first, build] = bases();
    let top = build.ancestors().last().unwrap().to_owned();
    for (base, project) in [(first, W), (top, "~")] {
        for tool in [
            "node say.js",
            "cmd /d /c 'npm --version'",
            "python say.py",
            "git clone -q repo copy",
            "cargo build -q --manifest-path hello/Cargo.toml",
            "cmd /d /c 'dir /b & copy say.py said.py & del said.py'",
            "powershell -NoProfile -Command 'Get-ChildItem -Name; Remove-Item said.txt'",
            "pwsh -NoProfile -Command 'Get-ChildItem -Name; Remove-Item said.txt'",
        ] {
            let program = format!("{}.exe", tool.split(' ').next().unwrap());
            if !path.iter().any(|folder| folder.join(&program).is_file()) {
                say(&format!("answer: this machine has no {program}\n"));
                continue;
            }
            let does = |confined: bool| {
                let ground = Ground::new(&base);
                let at = ground.at(project);
                prepare(Path::new(&at));
                let grant = Grant {
                    allow: Side {
                        read: listed(path.iter().chain([&*SYSROOT]).map(absolute)),
                        write: listed([absolute(&at)]),
                        ..Side::default()
                    },
                    ..Grant::default()
                };
                let source = format!(
                    "within [dir: '{at}', env: [:, PATH: '{joined}', TEMP: '{at}', TMP: '{at}', CARGO_HOME: '{at}\\cargo']] {{ {tool} }}"
                );
                let out = confinement::run(stack(confined.then(|| layer(grant))), &source);
                let cut = |text: &str| text.chars().take(400).collect::<String>();
                format!(
                    "{} {:?} {:?}",
                    out.status,
                    cut(&out.stdout),
                    cut(&out.stderr)
                )
            };
            say(&format!(
                "answer, {} {project}: {tool}\n  outside {}\n  inside {}\n",
                base.display(),
                does(false),
                does(true)
            ));
        }
    }
}

/// A project in which each of the tools has something to do.
fn prepare(project: &Path) {
    for (file, text) in [
        (
            "part.js",
            "module.exports = require('fs').realpathSync('.')",
        ),
        ("say.js", "console.log(require('./part.js'))"),
        ("say.py", "import os; print(sorted(os.listdir('.')))"),
        ("said.txt", ""),
    ] {
        fs::write(project.join(file), text).unwrap();
    }
    for (program, arguments) in [
        ("git", "init -q repo"),
        (
            "git",
            "-C repo -c user.name=ral -c user.email=ral commit -q --allow-empty -m one",
        ),
        ("cargo", "new -q --vcs none hello"),
    ] {
        let mut made = Command::new(program);
        made.args(arguments.split(' ')).current_dir(project);
        let made = made.output().unwrap();
        assert!(made.status.success(), "{program} {arguments}: {made:?}");
    }
}
