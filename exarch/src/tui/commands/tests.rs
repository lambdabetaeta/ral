use super::{Handoff, cmd_export, lookup_command, route_submit, unrecognized_command};
use crate::tui::app::CommandCtx;
use crate::tui::app::tests::{app_of, ctx, text};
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
    for text in [
        "just a prompt",
        "/home/x/y.rs is broken",
        "/y.rs is broken",
        "// is a comment",
        "/ is nearly full",
    ] {
        assert_eq!(unrecognized_command(text), None, "{text}");
    }
}

/// `/export` writes a new file only; the one already there is left alone.
#[test]
fn export_refuses_to_overwrite() {
    let dir = OwnDir::for_test("export-overwrite").expect("a test directory");
    let mut agent = crate::agent::testkit::trunk(false);
    crate::agent::testkit::close_exchange(&mut agent, "exportable prompt", "reply");
    let recorder = agent.emitter();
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

#[test]
fn an_attached_window_leaves_the_exarchate_to_itself_and_has_none_of_its_accounts() {
    let agent = crate::agent::testkit::trunk(false);
    let (mut app, _served) = app_of(&agent);
    let attached = CommandCtx {
        provider_source: Err("the accounts are kept elsewhere"),
        ..ctx()
    };
    assert_eq!(route_submit("/login".into(), &mut app, &attached), None);
    assert!(app.overlay.is_none());
    assert!(text(&mut app, agent.id()).contains("the accounts are kept elsewhere"));
    let left = route_submit("/detach".into(), &mut app, &attached);
    assert_eq!(left, Some(Handoff::Detach));
}
