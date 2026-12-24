use super::{cmd_export, lookup_command, unrecognized_command};
use crate::tui::app::CommandCtx;
use crate::tui::app::tests::{app_of, ctx};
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
    let mut agent = crate::agent::testkit::trunk(false);
    crate::agent::testkit::close_exchange(&mut agent, "exportable prompt", "reply");
    let recorder = agent.seam();
    recorder.certify().unwrap();
    let (mut app, served) = app_of(&agent);
    let ctx = CommandCtx {
        dial: &*served.0,
        ..ctx()
    };
    let fresh = dir.path().join("fresh.txt");
    cmd_export(&mut app, &ral_core::path::shown(&fresh), &ctx);
    assert!(
        std::fs::read_to_string(&fresh)
            .unwrap()
            .contains("exportable prompt")
    );
    let dest = dir.path().join("out.txt");
    std::fs::write(&dest, "keep me").expect("a file to protect");
    cmd_export(&mut app, &ral_core::path::shown(&dest), &ctx);
    assert_eq!(std::fs::read_to_string(&dest).expect("it reads"), "keep me");
}
