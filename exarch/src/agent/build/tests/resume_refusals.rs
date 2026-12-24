//! Engine preflight must not alter the admitted crash prefix.

use super::resume::{founded, options, planned, scan_run};
use super::*;
#[cfg(unix)]
use crate::agent::recover::preflight;
use crate::record::recover::admit;

#[test]
fn chat_preflight_refuses_before_truncating_the_torn_tail() {
    use std::io::{Seek, SeekFrom, Write};

    let dir = tmp("resume-chat");
    drop(founded(&dir, "resume-chat"));
    {
        let mut file = dir.open_update(RECORD).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(b"{").unwrap();
    }
    let before = dir.read(RECORD).unwrap();
    let (tree, admitted, options) = planned(&dir);
    assert!(tree.tear().is_some());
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
        admitted,
        &options,
    )
    .err()
    .expect("chat lacks the tools needed to resume");
    assert!(
        refused.to_string().contains("with harness tools"),
        "{refused}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), before);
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
        furnish: false,
        first: factory.engine(None).unwrap(),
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
        &options(),
    )
    .err()
    .expect("the run's shells were in this process");
    assert!(
        refused.to_string().contains("where the run's shells were"),
        "{refused}"
    );
    assert_eq!(factory.dialled(), 1);
    assert_eq!(dir.read(RECORD).unwrap(), before);
}

#[test]
fn admission_refuses_an_orderly_closed_forest_without_appending() {
    let dir = tmp("resume-closed");
    let root = founded(&dir, "resume-closed");
    root.mailbox.close(Cause::Ended, None).unwrap();
    drop(root);
    let before = dir.read(RECORD).unwrap();
    let mut tree = scan_run(&dir);
    let refused = admit(&mut tree, &options(), |_, _| Ok(()))
        .err()
        .expect("there is no live root to reopen");
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
    assert_eq!(dir.read(RECORD).unwrap(), before);
}
