//! Engine preflight must not alter the admitted crash prefix.

#[cfg(unix)]
use super::resume::scan_exarchate;
use super::resume::{planned, started};
use super::*;
#[cfg(unix)]
use crate::agent::recover::preflight;

#[test]
fn chat_preflight_refuses_before_truncating_the_torn_tail() {
    use std::io::{Seek, SeekFrom, Write};

    let dir = tmp("resume-chat");
    drop(started(&dir, "resume-chat"));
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
        Some(&scripted("new-model", Script::new())),
        tree,
        admitted,
        &options,
    )
    .err()
    .expect("a chat is not where its agents worked");
    assert!(
        refused
            .to_string()
            .contains("where the exarchate's agents worked"),
        "{refused}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn socket_preflight_refuses_before_attaching_and_leaves_the_prefix_alone() {
    let dir = tmp("resume-socket");
    drop(started(&dir, "resume-socket"));
    let before = dir.read(RECORD).unwrap();
    let factory = FakeFactory::new([Guest::Closes]);
    let launch = LaunchEngine {
        factory: factory.clone(),
        session: crate::boot::test_session(),
    };
    let refused = preflight(
        launch_config(&dir, 0),
        "system".into(),
        launch,
        Some(&scripted("new-model", Script::new())),
        &scan_exarchate(&dir),
    )
    .err()
    .expect("the exarchate's shells were in this process");
    assert!(
        refused
            .to_string()
            .contains("where the exarchate's agents worked"),
        "{refused}"
    );
    assert_eq!(factory.dialled(), 0);
    assert_eq!(dir.read(RECORD).unwrap(), before);
}
