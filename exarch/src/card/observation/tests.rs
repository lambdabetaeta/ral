use super::*;
use ral_core::fact::AuditIo;
use ral_core::shell::runtime::CommandOrigin;

/// The shown command word-splits back to the argv that ran.
#[test]
fn an_exec_line_reparses_to_its_argv() {
    let argv = ["echo", "hello world", "*.rs", "it's", ""];
    let command = Command::new(
        argv[0],
        argv[1..].iter().map(ToString::to_string),
        0,
        CommandOrigin::External,
        AuditIo::default(),
        None,
    );
    let Card(marks) = observation_card(&Landed::Effect(Effect::Command(command)));
    let Mark::Text { spans } = &marks[0] else {
        panic!("expected a text mark");
    };
    let line: String = spans.iter().map(|s| s.text.as_str()).collect();
    let shown = line
        .strip_prefix("$ ")
        .and_then(|s| s.strip_suffix(" → 0"))
        .expect("the `$ … → status` frame");
    assert_eq!(
        shlex::split(shown).expect("the rendered line re-parses"),
        argv.map(String::from)
    );
}
