//! `synod --serve`, the test being its window.
#![cfg(target_os = "linux")]
#![allow(clippy::disallowed_methods, reason = "test code")]

#[allow(dead_code)]
#[path = "../../exarch-gui/tests/harness/mod.rs"]
mod harness;
#[allow(dead_code)]
#[path = "../../exarch/tests/integration/model.rs"]
mod model;

use harness::{Home, Stream, refused, scripted};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;

const FLAGS: [&str; 3] = ["--serve", "--provider=fake", "--model=scripted"];

fn serve(home: &Home, more: &[String]) -> Command {
    let mut command = home.command(env!("CARGO_BIN_EXE_synod"), &FLAGS);
    command.args(more);
    command
}

fn configured(home: &Home) -> (model::Model, Sender<String>) {
    let scripted = scripted(home);
    std::fs::copy(
        home.at(".config/exarch/config.ral"),
        home.dir(".config/synod").join("providers.ral"),
    )
    .unwrap();
    scripted
}

#[test]
fn a_host_that_can_run_no_machine_serves_with_an_ordinary_folder() {
    let home = Home::new();
    let (_model, tell) = configured(&home);
    let docs = home.dir("docs");
    let mut starter = Stream::open(serve(&home, &[format!("--folder={}/", docs.display())]));
    let run = starter.greeted();
    starter.run(
        &tell,
        &format!("echo hi > '{}/x'", docs.display()),
        "turnip",
    );
    assert!(docs.join("x").exists(), "{}", starter.heard);
    starter.end();

    // It takes no --base, so its log names none to be opened with.
    let log = std::fs::read_to_string(run.join("record.jsonl")).unwrap();
    assert!(!log.contains(r#""profile""#), "{log}");
    let mut starter = Stream::open(serve(&home, &[format!("--resume={}", run.display())]));
    assert_eq!(starter.greeted(), run);
    starter.end();
}

#[test]
fn a_home_and_its_settings_are_refused_before_anything_is_made() {
    let home = Home::new();
    let _model = configured(&home);
    for (folder, why) in [
        (home.path().to_owned(), "your whole home folder"),
        (home.at(".config"), "keep their own settings"),
    ] {
        let told = refused(serve(&home, &[format!("--folder={}/", folder.display())]));
        assert!(told.contains(why), "{told}");
    }
    assert_eq!(home.runs("synod"), Vec::<PathBuf>::new());
}

#[test]
fn a_machine_that_cannot_run_and_a_base_are_refused_with_why_and_leave_nothing() {
    let home = Home::new();
    let _model = configured(&home);
    let told = refused(serve(&home, &["--vm".into()]));
    assert!(told.trim().len() > 20, "{told}");
    let told = refused(serve(&home, &["--base=dangerous".into()]));
    assert!(told.contains("takes no --base"), "{told}");
    assert_eq!(home.runs("synod"), Vec::<PathBuf>::new());
}
