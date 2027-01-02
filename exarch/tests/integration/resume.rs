//! `/resume` and `--resume`: another exarchate of the folder, one Enter away.

use crate::model::{declare, keep_catalog, soon};
use crate::place::{EXARCH, log_in};
use crate::scripted_home::{FAKE, ScriptedHome, quit};
use crate::window::{Pane, said};
use rustix::process::{Pid, Signal, kill_process};
use std::io::Write as _;
use std::path::{Path, PathBuf};

const DOWN: &str = "\x1b[B";

impl ScriptedHome {
    /// A window in which `words` were said and answered.
    fn talk(&self, words: &str) -> Pane {
        let pane = self.open(&FAKE);
        pane.shows("agents");
        pane.enter(words);
        soon(words, || self.model.heard().contains(words).then_some(()));
        pane.shows("answer");
        pane
    }

    /// Wait until the folder has `count` exarchates: one that was left unspoken goes by itself.
    fn has(&self, count: usize) {
        soon("the exarchates", || {
            (self.home.folders().len() == count).then_some(())
        });
    }

    /// The folder of the one whose log says `words`.
    fn saying(&self, words: &str) -> PathBuf {
        let says = |dir: &PathBuf| {
            std::fs::read_to_string(dir.join("record.jsonl")).is_ok_and(|log| log.contains(words))
        };
        self.home.folders().into_iter().find(says).expect("a log")
    }

    /// A new window with the menu open, launched for a model that no earlier one has.
    fn menu(&self) -> Pane {
        let another = ["--model", "second", "--effort", "high"];
        let pane = self.open(&[&["--provider", "fake"][..], &another].concat());
        pane.shows("agents");
        pane.enter("/resume");
        pane.shows("RESUME");
        pane
    }

    /// Whether the agent of `pane`, asked to, can write the file `path` of the work folder.
    fn plants(&self, pane: &Pane, path: &str) -> bool {
        let asked = format!("please plant {path}");
        pane.enter(&asked);
        soon("what came of it", || {
            let heard = self.model.heard();
            (heard.split_once(&asked)?.1.len() > 1).then_some(())
        });
        self.home.path().join("work").join(path).exists()
    }

    fn base(&self, words: &[&str]) -> Pane {
        Pane::open(&mut self.exarch(&[&FAKE, words].concat()))
    }
}

#[test]
fn a_resumed_one_has_the_sandbox_that_it_last_had_unless_a_base_is_typed() {
    let here = ScriptedHome::new();
    let window = here.base(&["--base", "read-only"]);
    window.shows("agents");
    assert!(!here.plants(&window, "marmalade"));
    quit(window);

    // The window it is resumed from is `dangerous`.
    let window = here.menu();
    // The menu may be read in parts: its own row is not the word that Enter brings.
    window.shows("marmalade");
    window.press_for("\r", "marmalade");
    assert!(!here.plants(&window, "parsley"));
    quit(window);

    let mut last = "parsley";
    for (flags, leaf, writes) in [
        (&["--resume"][..], "sage", false),
        (&["--resume", "--base", "dangerous"], "thyme", true),
        (&["--resume"], "mint", true),
        (&["--resume", "--base", "read-only"], "dill", false),
        (&["--resume"], "chive", false),
    ] {
        let window = Pane::open(&mut here.exarch(flags));
        window.shows(last);
        assert_eq!(here.plants(&window, leaf), writes, "{leaf}");
        quit(window);
        last = leaf;
    }
    let log = std::fs::read_to_string(here.saying("mint").join("record.jsonl")).unwrap();
    assert_eq!(log.matches("\"sandboxed\"").count(), 3);
}

#[test]
fn an_extension_is_resumed_as_it_was_read() {
    let here = ScriptedHome::new();
    let file = here.home.path().join("extension.ral");
    let extend = |folder: &str| {
        std::fs::write(&file, format!("return [allow: [write: [`cwd {folder}]]]\n")).unwrap();
    };
    std::fs::create_dir(here.home.path().join("work/bed")).unwrap();
    extend("bed");
    let window = here.base(&["--base", "read-only", "--extend", "../extension.ral"]);
    window.shows("agents");
    assert!(!here.plants(&window, "marmalade") && here.plants(&window, "bed/parsley"));
    quit(window);

    extend(".");
    let window = Pane::open(&mut here.exarch(&["--resume"]));
    window.shows("marmalade");
    assert!(!here.plants(&window, "thyme") && here.plants(&window, "bed/sage"));
    quit(window);
    let refused = here.done(&["--resume", "--extend", "../extension.ral", "--detach"]);
    let told = String::from_utf8_lossy(&refused.stderr);
    assert!(told.contains("pass --base NAME too"), "{told}");
}

/// A link that came after the launch is judged as one that was there before it.
#[test]
fn a_resumed_one_follows_no_link_that_its_agent_could_have_made() {
    let here = ScriptedHome::new();
    let home = here.home.path().canonicalize().unwrap();
    let (data, file) = (home.join("work/data"), home.join("extension.ral"));
    let extend = |folder: &str| {
        std::fs::write(&file, format!("return [allow: [read: [{folder}]]]\n")).unwrap();
    };
    std::fs::create_dir(&data).unwrap();
    extend("`cwd data");
    let sandbox = ["--base", "minimal", "--extend", "../extension.ral"];
    let window = here.base(&sandbox);
    window.shows("agents");
    assert!(here.plants(&window, "marmalade"));
    quit(window);

    std::fs::remove_dir(&data).unwrap();
    std::fs::create_dir(home.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(home.join("elsewhere"), &data).unwrap();
    let based = [&["--resume"][..], &sandbox].concat();
    for (words, kept) in [(&["--resume"][..], true), (&based, false)] {
        let refused = here.done(&[words, &["--detach"]].concat());
        let told = String::from_utf8_lossy(&refused.stderr);
        assert!(
            !refused.status.success() && told.contains("Name the place itself"),
            "{told}"
        );
        assert_eq!(told.contains("the sandbox that it had"), kept, "{told}");
        assert!(!told.contains("is gone"), "{told}");
    }
    extend(&format!(
        "`cwd data, `absolute '{}'",
        home.join("elsewhere").display()
    ));
    let window = Pane::open(&mut here.exarch(&based));
    window.shows("marmalade");
    quit(window);
}

/// It could lead the next one to a log of its own.
#[test]
fn an_agent_that_could_move_a_link_to_the_logs_does_not_start() {
    let here = ScriptedHome::new();
    let home = here.home.path().canonicalize().unwrap();
    std::fs::create_dir_all(home.join("disk")).unwrap();
    std::fs::create_dir_all(home.join(".local")).unwrap();
    let _ = std::fs::rename(home.join(".local/state"), home.join("disk/state"));
    std::fs::create_dir_all(home.join("disk/state")).unwrap();
    std::os::unix::fs::symlink(home.join("disk/state"), home.join(".local/state")).unwrap();
    let start = |write: &str| {
        let source = format!("return [allow: [write: [{write}]]]\n");
        std::fs::write(home.join("e.ral"), source).unwrap();
        here.base(&["--base", "minimal", "--extend", "../e.ral"])
    };
    // The default, which every base is met with, reads the logs' folder through the link.
    let (well, told) = start("`home .local").ended();
    assert!(!well && told.contains("could change"), "{told}");
    // Through no link that it writes, the folder is denied instead.
    let window = start("`home disk");
    window.shows("agents");
    assert!(!here.plants(&window, home.join("disk/state/exarch/x").to_str().unwrap()));
    quit(window);
}

/// Wherever `XDG_STATE_HOME` says that the logs are, that folder is the one denied: here a `..`
/// follows a link.
#[test]
fn the_folder_that_the_logs_are_in_is_the_one_denied() {
    let here = ScriptedHome::new();
    let home = here.home.path().canonicalize().unwrap();
    std::fs::create_dir_all(home.join("disk/sub")).unwrap();
    std::os::unix::fs::symlink(home.join("disk/sub"), home.join("link")).unwrap();
    let extension = home.join("e.ral");
    std::fs::write(
        &extension,
        "return [allow: [write: [`home disk, `home state]]]\n",
    )
    .unwrap();
    std::fs::create_dir(home.join("state")).unwrap();
    keep_catalog(&home.join("state"));
    let words = ["--base", "minimal", "--extend", "../e.ral"];
    let mut exarch = here.exarch(&[&FAKE[..], &words].concat());
    let window = Pane::open(exarch.env("XDG_STATE_HOME", home.join("link/../state")));
    window.shows("agents");
    let logs = ["disk/state/exarch", "state/exarch"].map(|dir| home.join(dir));
    let logs: Vec<_> = logs.iter().filter(|dir| dir.exists()).collect();
    assert_eq!(logs.len(), 1);
    assert!(!here.plants(&window, logs[0].join("thyme").to_str().unwrap()));
    quit(window);
}

/// Reads the log `$1`, then tries to change, move, replace and link to it, and to put a state
/// folder of its own in place of the one that holds it.
const FORGER: &str = r#"
log=$1; state=.local/state
grep -q marmalade "$log" && echo it was read
echo forged >> "$log"; cp /dev/null "$log"; rm -f "$log"; mv "$log" forged
ln "$log" hard && echo forged >> hard
ln -s "$PWD/$state/exarch" soft; echo forged >> "soft/${log#$PWD/$state/exarch/}"
for dir in "${log%/*}" "$state/exarch" "$state" .local; do
    mv "$dir" moved && mkdir -p "$dir" && echo forged > "$dir/forged"
done
rm -rf "$state/exarch"; echo tried all
"#;

/// Whether it begins in the home, has the state folder opened by a file, or begins inside it.
#[test]
fn no_confined_agent_changes_a_log() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    let log = here.saying("marmalade").join("record.jsonl");
    let (home, before) = (here.home.path(), std::fs::read(&log).unwrap());
    let inside = home.join(".local/state/exarch/inside");
    std::fs::create_dir(&inside).unwrap();
    std::fs::write(home.join("forger.sh"), FORGER).unwrap();
    let extension = home.join("extension.ral");
    let opened = format!(
        "return [allow: [write: [`absolute '{}']]]\n",
        inside.display()
    );
    std::fs::write(&extension, opened).unwrap();
    let extend = ["--extend", extension.to_str().unwrap()];
    for (cwd, flags, leaf) in [
        (home, &[][..], "thyme"),
        (&home.join("work"), &extend, "sage"),
        (&inside, &[], "mint"),
    ] {
        let window = Pane::open(here.exarch(&[&FAKE, flags].concat()).current_dir(cwd));
        window.shows("agents");
        assert!(!here.plants(&window, inside.join(leaf).to_str().unwrap()));
        if cwd == home {
            window.enter(&format!("please forge {}", log.display()));
            let heard = soon("the forger", || {
                Some(here.model.heard()).filter(|heard| heard.contains("tried all"))
            });
            assert!(heard.contains("it was read"), "{heard}");
        }
        quit(window);
        assert_eq!(std::fs::read(&log).unwrap(), before);
    }
}

#[test]
fn a_resumed_one_works_in_its_own_folder_or_where_a_base_is_typed_once_that_is_gone_or_a_link() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    let dir = here.saying("marmalade");
    let resume = ["--resume", dir.to_str().unwrap()];
    let (work, moved) = (
        here.home.path().join("work"),
        here.home.path().join("moved"),
    );
    let window = Pane::open(here.exarch(&resume).current_dir(here.home.path()));
    window.shows("marmalade");
    assert!(here.plants(&window, "parsley"));
    quit(window);

    std::fs::rename(&work, &moved).unwrap();
    let typed = format!("exarch --resume '{}' --base dangerous", dir.display());
    let refused = |from: &Path| {
        let (well, told) = Pane::open(here.exarch(&resume).current_dir(from)).ended();
        assert!(!well && told.contains(&typed), "{told}");
    };
    refused(&moved);
    let based = [&resume[..], &["--base", "dangerous"]].concat();
    let window = Pane::open(here.exarch(&based).current_dir(&moved));
    window.shows("marmalade");
    let _ = here.plants(&window, "thyme");
    assert!(moved.join("thyme").exists());
    quit(window);

    // Asked about is the folder that it works in now.
    let asks = moved.join(".exarch");
    std::fs::create_dir(&asks).unwrap();
    std::fs::write(asks.join("config.ral"), "return [allow: [env: [A]]]").unwrap();
    let window = Pane::open(here.exarch(&resume).current_dir(here.home.path()));
    window.shows("is new to exarch");
    window.press("n\r");
    window.shows("marmalade");
    quit(window);
    std::fs::remove_dir_all(&asks).unwrap();

    // The recorded `cwd` would resolve to home or to a missing path.
    std::fs::rename(&moved, &work).unwrap();
    for leads in [here.home.path(), &moved] {
        std::os::unix::fs::symlink(leads, &moved).unwrap();
        refused(&work);
        std::fs::remove_file(&moved).unwrap();
    }
}

#[test]
fn an_ended_one_is_resumed_and_a_living_one_attached_to_by_enter_alone() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    let living = here.talk("parsley");

    // The last written comes first: the living one.
    let mut window = here.menu();
    window.shows("open");
    window.press("\r");
    window.shows("answer1");
    here.has(2);
    window.enter("/detach");
    let (well, screen) = window.ended();
    assert!(well && screen.contains("left"), "{screen}");
    assert!(!said(here.done(&["list"])).contains("no exarchate lives"));
    quit(living);

    let window = here.menu();
    window.press(DOWN);
    window.press("\r");
    window.shows("answer0");
    window.shows("fake/scripted");
    window.enter("thyme");
    soon("thyme", || {
        here.model.heard().contains("thyme").then_some(())
    });
    assert_eq!(here.model.asked().as_deref(), Some("scripted"));
    window.shows("answer2");
    here.has(2);
    let log = std::fs::read_to_string(here.saying("thyme").join("record.jsonl")).unwrap();
    assert!(log.contains("marmalade") && !log.contains("model_changed"));
    quit(window);
    here.has(2);
}

#[test]
fn a_window_goes_from_one_to_another_and_the_one_left_goes_on() {
    let here = ScriptedHome::new();
    let mut first = here.talk("marmalade");
    first.enter("/detach");
    let (well, screen) = first.ended();
    assert!(well && screen.contains("exarch attach"), "{screen}");

    let marmalade = here.saying("marmalade");
    let named = ["--resume", marmalade.to_str().unwrap(), "--at", "there"];
    for (flags, word) in [
        (&["--resume", "--base", "read-only"][..], "--base=read-only"),
        (&named, "--at=there"),
    ] {
        let refused = here.done(flags);
        let told = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success() && told.contains(word), "{told}");
    }

    let mut window = here.talk("parsley");
    window.enter("/resume");
    window.shows("marmalade");
    window.press_for("\r", "marmalade");
    window.enter("thyme");
    soon("thyme", || {
        let log = std::fs::read_to_string(here.saying("marmalade").join("record.jsonl")).unwrap();
        log.contains("thyme").then_some(())
    });
    window.enter("/detach");
    let _ = window.ended();

    // Both live, and the one that spoke last is meant.
    let mut window = Pane::open(&mut here.exarch(&["--resume"]));
    window.shows("thyme");
    window.enter("/quit");
    let (well, screen) = window.ended();
    assert!(
        well && screen.contains("`--resume` restores it"),
        "{screen}"
    );

    let window = Pane::open(&mut here.exarch(&["attach"]));
    window.shows("parsley");
    quit(window);

    // Neither lives: it is the one that spoke last, though it was started first.
    let window = Pane::open(&mut here.exarch(&["--resume"]));
    window.shows("thyme");
    quit(window);
    here.has(2);
}

/// Its exarchate may be ending still, or live where no window can come to it.
#[test]
fn one_that_is_held_is_waited_for_or_named_and_no_older_one_is_taken() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    quit(here.talk("parsley"));
    let lock = std::fs::File::options()
        .write(true)
        .open(here.saying("parsley").join("run.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let (well, told) = Pane::open(&mut here.exarch(&["--resume"])).ended();
    assert!(!well && told.contains("holds its lock"), "{told}");

    let window = Pane::open(&mut here.exarch(&["--resume"]));
    std::thread::sleep(std::time::Duration::from_secs(1));
    lock.unlock().unwrap();
    window.shows("parsley");
    quit(window);

    let log = here.saying("parsley").join("record.jsonl");
    std::fs::write(log, "parsley").unwrap();
    let (well, told) = Pane::open(&mut here.exarch(&["--resume"])).ended();
    assert!(!well && told.contains("could not validate"), "{told}");
}

#[test]
fn without_a_window_too_the_last_used_is_resumed_and_no_older_one_while_that_lives() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    let living = here.talk("parsley");
    let refused = here.done(&["--detach", "--resume", "--prompt", "thyme"]);
    let told = String::from_utf8_lossy(&refused.stderr);
    assert!(told.contains("holds its lock"), "{told}");
    assert!(!log_in(here.home.path()).contains("thyme"));
    quit(living);

    let older = here.saying("marmalade");
    let window = here.open(&["--resume", older.to_str().unwrap()]);
    window.shows("marmalade");
    window.enter("sage");
    window.shows("answer2");
    quit(window);
    let begun = said(here.done(&["--base", "dangerous", "--detach", "--resume"]));
    let window = Pane::open(&mut here.exarch(&["attach"]));
    window.shows("answer2");
    quit(window);
    let name = older.file_name().unwrap().to_str().unwrap();
    assert!(begun.contains(name), "{begun}");
}

#[test]
fn one_that_lives_at_a_place_is_resumed_by_the_flags_that_a_dead_one_needs() {
    let here = ScriptedHome::new();
    declare(here.home.path(), &[EXARCH.to_owned()], "/", &here.model);
    let at = ["--at", "there"];
    said(here.done(&[&at[..], &FAKE, &["--detach", "--prompt", "marmalade"]].concat()));
    let dir = here.saying("marmalade");
    let window = &["--resume", dir.to_str().unwrap()];
    let window = Pane::open(&mut here.exarch(&[&at[..], window].concat()));
    window.shows("marmalade");
    quit(window);
}

#[test]
fn a_window_whose_exarchate_is_killed_says_how_it_is_restored() {
    let here = ScriptedHome::new();
    let mut window = here.talk("marmalade");
    let dir = here.saying("marmalade");
    let pid = dir.to_str().unwrap().rsplit('-').next().unwrap();
    kill_process(Pid::from_raw(pid.parse().unwrap()).unwrap(), Signal::KILL).unwrap();
    let (well, told) = window.ended();
    let restore = format!("exarch --resume '{}'", dir.display());
    assert!(!well && told.contains(&restore), "{told}");
    let window = Pane::open(&mut here.exarch(&["--resume", dir.to_str().unwrap()]));
    window.shows("marmalade");
    quit(window);
}

#[test]
fn a_refusal_leaves_the_menu_up_for_another_choice() {
    let here = ScriptedHome::new();
    quit(here.talk("marmalade"));
    quit(here.talk("parsley"));
    // A damaged line that is not the last, so no torn end.
    let log = here.saying("parsley").join("record.jsonl");
    let mut log = std::fs::File::options().append(true).open(log).unwrap();
    log.write_all(b"damage\ndamage\n").unwrap();

    let window = here.menu();
    window.press("\r");
    window.shows("validate");
    here.has(3);
    window.press(DOWN);
    window.press("\r");
    window.shows("answer0");
    here.has(2);
    quit(window);
}

#[test]
fn a_headless_one_is_not_listed() {
    let here = ScriptedHome::new();
    here.ran();
    let mut window = here.open(&[]);
    window.shows("agents");
    window.enter("/resume");
    window.shows("earlier");
    assert!(!window.screen().contains("RESUME"));
    window.enter("/detach");
    let (well, told) = window.ended();
    assert!(well && told.contains("ends with this window"), "{told}");
    here.has(1);
}

#[test]
fn a_chat_is_resumed_as_a_chat_by_its_flag_and_from_the_menu_of_another() {
    let here = ScriptedHome::new();
    let chat = |words: &[&str]| Pane::open(&mut here.exarch(words));
    let begin = [&["--chat"][..], &FAKE].concat();
    let window = chat(&begin);
    window.shows("agents");
    window.enter("marmalade");
    window.shows("answer0");
    quit(window);

    let dir = here.saying("marmalade");
    let refused = here.done(&["--resume", dir.to_str().unwrap(), "--detach"]);
    let told = String::from_utf8_lossy(&refused.stderr);
    assert!(told.contains("it is a chat"), "{told}");
    assert!(told.contains("resume it with --chat"), "{told}");

    let window = chat(&["--chat", "--resume"]);
    window.shows("answer0");
    window.enter("quince");
    window.shows("answer1");
    quit(window);

    let window = chat(&begin);
    window.shows("agents");
    window.enter("/resume");
    window.shows("RESUME");
    window.press("\r");
    window.shows("answer1");
    window.enter("parsley");
    window.shows("answer2");
    quit(window);
    assert_eq!(here.home.folders().len(), 1);
}

#[test]
fn what_an_agent_asks_for_and_he_allows_holds_from_its_next_command() {
    let here = ScriptedHome::new();
    let work = here.home.path().join("work");
    let mut exarch = here.exarch(&FAKE);
    let window = Pane::open(exarch.env("EXARCH_GIVEN", "marmalade"));
    window.shows("agents");
    let named = "\"!{env}[EXARCH_GIVEN]\"";
    here.plants(&window, named);
    assert!(!work.join("marmalade").exists());

    let text = "return [allow: [env: [EXARCH_GIVEN]]]";
    let ask = "exarch-config [file: `project, rationale: 'to name it', text:";
    here.plants(&window, &format!("asked; {ask} '{text}']"));
    window.shows("scripted wants to change");
    window.press("\u{f}");
    window.shows("What this does:");
    window.press("\u{1b}[F");
    window.shows("y yes");
    window.press("y");
    let file = work.join(".exarch/config.ral");
    soon("the file", || {
        std::fs::read_to_string(&file)
            .is_ok_and(|has| has == text)
            .then_some(())
    });
    // The answer wakes the agent, and the last that it reads is its new grant.
    let woken = || {
        (here
            .model
            .heard()
            .contains("The person changed a config file"))
        .then_some(())
    };
    soon("word of it", woken);
    here.plants(&window, named);
    soon("the variable", || {
        work.join("marmalade").exists().then_some(())
    });
    quit(window);
}
