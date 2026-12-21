//! Engine preflight must not alter the admitted crash prefix.

use super::resume::{founded, planned, scan_run};
use super::*;
#[cfg(unix)]
use crate::agent::recover::preflight;
use crate::record::recover::{ResumeOptions, admit_resume};

#[test]
fn chat_preflight_refuses_before_quarantining_the_torn_tail() {
    use std::io::{Seek, SeekFrom, Write};

    let dir = tmp("resume-chat");
    drop(founded(&dir, "resume-chat"));
    {
        let mut file = dir.open_update(RECORD).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(b"{").unwrap();
    }
    let before = dir.read(RECORD).unwrap();
    let (tree, plan) = planned(&dir);
    assert!(tree.tear.is_some());
    let cfg = LaunchConfig {
        tools: Toolset::default(),
        ..launch_config(&dir, 0)
    };
    let refused = crate::host::Host::resume(
        cfg,
        "system".into(),
        identity_engine("resume-chat"),
        &scripted("new-model", Script::new()),
        tree,
        plan,
    )
    .err()
    .expect("chat lacks the tools needed to resume");
    assert!(
        refused.to_string().contains("with harness tools"),
        "{refused}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), before);
    assert!(dir.try_stat("record.jsonl.crash").unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn wire_preflight_refuses_before_attaching_and_leaves_the_prefix_alone() {
    let dir = tmp("resume-wire");
    drop(founded(&dir, "resume-wire"));
    let before = dir.read(RECORD).unwrap();
    let (spec, session) = crate::boot::test_attach();
    let factory = FakeFactory::new(Guest::Closes);
    let launch = LaunchEngine::Wire(Box::new(WireLaunch {
        first: factory.engine().unwrap(),
        factory: factory.clone(),
        spec,
        session,
    }));
    let refused = preflight(
        launch_config(&dir, 0),
        "system".into(),
        launch,
        &scripted("new-model", Script::new()),
        &scan_run(&dir),
    )
    .err()
    .expect("resume needs an in-process engine");
    assert!(
        refused.to_string().contains("in-process launch"),
        "{refused}"
    );
    assert_eq!(factory.dialled(), 1);
    assert_eq!(dir.read(RECORD).unwrap(), before);
}

#[test]
fn admission_refuses_an_orderly_closed_forest_without_appending() {
    let dir = tmp("resume-closed");
    let root = founded(&dir, "resume-closed");
    root.address()
        .close(Cause::Ended, None, |id| root.fleet.registry.get(id))
        .unwrap();
    drop(root);
    let before = dir.read(RECORD).unwrap();
    let mut tree = scan_run(&dir);
    let refused = admit_resume(
        &mut tree,
        ResumeOptions {
            now: crate::app::now_unix_ms(),
            headless: false,
            seed: None,
            allow_schedule: false,
            resume_on_reset: false,
        },
        |_, _| Ok(()),
        crate::agent::recover::timer_successor,
    )
    .err()
    .expect("there is no live root to reopen");
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
    assert_eq!(dir.read(RECORD).unwrap(), before);
}
