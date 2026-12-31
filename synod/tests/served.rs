//! `synod --serve`, the test being its window.
#![cfg(target_os = "linux")]
#![allow(clippy::disallowed_methods, reason = "test code")]

#[allow(dead_code)]
#[path = "../../exarch-gui/tests/harness/mod.rs"]
mod harness;
#[allow(dead_code)]
#[path = "../../exarch/tests/integration/model.rs"]
mod model;

use harness::{Home, refused};
use std::path::PathBuf;
use std::process::Command;

const FLAGS: [&str; 3] = ["--serve", "--provider=fake", "--model=scripted"];

fn serve(home: &Home, more: &[String]) -> Command {
    let mut command = home.command(env!("CARGO_BIN_EXE_synod"), &FLAGS);
    command.args(more);
    command
}

#[test]
fn a_synod_whose_machine_cannot_run_starts_no_conversation() {
    let home = Home::new();
    let docs = home.dir("docs");
    let folder = format!("--folder={}/", docs.display());
    for more in [vec![folder.clone()], vec![folder, "--vm".into()]] {
        let told = refused(serve(&home, &more));
        assert!(told.contains("virtual machine"), "{told}");
    }
    assert_eq!(home.folders("synod"), Vec::<PathBuf>::new());
}

#[test]
fn a_base_a_place_and_a_chat_are_refused() {
    let home = Home::new();
    for flag in ["--base=dangerous", "--at=box", "--chat"] {
        let told = refused(serve(&home, &[flag.into()]));
        assert!(told.contains("Synod takes no --"), "{told}");
    }
}
