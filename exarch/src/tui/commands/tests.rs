use super::{cmd_export, lookup_command, unrecognized_command};
use crate::record::{Born, Emitter as Recorder, Started, Transcript, Voice};
use crate::tui::app::tests::{app_born, ctx};
use ral_core::own::OwnDir;

fn dispatch(input: &str) -> Option<(&'static str, String)> {
    lookup_command(input).map(|(spec, arg)| (spec.name, arg.to_string()))
}

/// Trailing text after an argless command is a prompt, not swallowed.
#[test]
fn argless_command_matches_alone_but_not_with_trailing_text() {
    assert_eq!(dispatch("/copy"), Some(("/copy", String::new())));
    assert_eq!(dispatch("/copy this"), None);
    assert_eq!(dispatch("/rewind 7"), None);
}

#[test]
fn unrecognized_command_flags_only_a_slash_typo() {
    assert_eq!(unrecognized_command("/bogus"), Some("/bogus"));
    assert_eq!(
        unrecognized_command("/bad_command here are the argv"),
        Some("/bad_command")
    );
    assert_eq!(unrecognized_command("/copy this"), None);
    assert_eq!(unrecognized_command("just a prompt"), None);
}

/// `/export` writes a new file only; the one already there is left alone.
#[test]
fn export_refuses_to_overwrite() {
    let dir = OwnDir::for_test("export-overwrite").expect("a test directory");
    let recorder = Recorder::create(&dir).unwrap();
    let born = Born {
        log_dir: OwnDir::clone(&dir),
        name: "main".into(),
        parent: None,
        resumed: None,
        reader: recorder.reader(),
    };
    let (mut app, _rx, root) = app_born(&born);
    let _head = recorder
        .begin(
            Started {
                session_id: root.id(),
                name: "main".into(),
                parent: None,
                returns: false,
                selected: crate::provider::Selected::for_test("test"),
                log_dir: dir.path().to_path_buf(),
                at_unix_ms: 0,
                grants: ral_core::protocol::RecordedGrants::default(),
            },
            vec![],
            vec![],
        )
        .unwrap();
    let _ = recorder
        .emit(Transcript::UserPrompt {
            turn: 1,
            text: "exportable prompt".into(),
            voice: Voice::Human,
            preface: None,
        })
        .unwrap();
    recorder.sync().unwrap();
    let fresh = dir.path().join("fresh.txt");
    cmd_export(&mut app, &ral_core::path::shown(&fresh), ctx().info);
    assert!(
        std::fs::read_to_string(&fresh)
            .unwrap()
            .contains("exportable prompt")
    );
    let dest = dir.path().join("out.txt");
    std::fs::write(&dest, "keep me").expect("a file to protect");
    cmd_export(&mut app, &ral_core::path::shown(&dest), ctx().info);
    assert_eq!(std::fs::read_to_string(&dest).expect("it reads"), "keep me");
}
