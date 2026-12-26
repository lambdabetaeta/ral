use super::*;
use crate::process::Placement;

mod inheritance;

/// Only `CreateProcessW`'s own failure is the program's: a batch image and a
/// NUL in an argument are ral's refusals.
#[test]
fn only_create_process_s_failure_is_the_program_s() {
    let refused = |launch: Launch| {
        matches!(
            launch.spawn(
                Placement::inherit(),
                &crate::process::SessionScope::default().child()
            ),
            Err(Unstarted::Refused(_))
        )
    };
    assert!(refused(Launch::new(r"C:\ral-no-such-dir\tool.bat")));
    let mut nul = Launch::new(r"C:\Windows\System32\cmd.exe");
    nul.arg("a\0b");
    assert!(refused(nul));
    assert!(matches!(
        Launch::new(r"C:\ral-no-such-dir\tool.exe").spawn(
            Placement::inherit(),
            &crate::process::SessionScope::default().child()
        ),
        Err(Unstarted::Program(_))
    ));
}

#[test]
fn a_refused_variable_is_named_and_its_secret_value_is_not() {
    let key = |name| PrepareStep::EnvironmentKey(crate::text::quote_native(OsStr::new(name)));
    let value = |name| PrepareStep::EnvironmentValue(crate::text::quote_native(OsStr::new(name)));
    for (name, secret, step, cause) in [
        ("BAD\0KEY", "value", key("BAD\0KEY"), PrepareInvalid::Nul),
        ("NUL", "secret\0value", value("NUL"), PrepareInvalid::Nul),
        ("", "value", key(""), PrepareInvalid::VariableName),
        ("A=B", "value", key("A=B"), PrepareInvalid::VariableName),
        ("=C:", "value", key("=C:"), PrepareInvalid::VariableName),
    ] {
        let edits = [(env_key(OsStr::new(name)), EnvEdit::Set(secret.into()))].into();
        let error = environment_block([], edits).unwrap_err();
        assert_eq!(error.step, step);
        assert_eq!(error.cause, PrepareCause::Invalid(cause));
    }
}

#[test]
fn the_systems_own_entries_reach_the_child() {
    let host = [("=C:", r"C:\work"), ("A", "a")].map(|(k, v)| (k.into(), v.into()));
    let edits = [(env_key(OsStr::new("B")), EnvEdit::Set("b".into()))].into();
    let block = String::from_utf16(&environment_block(host, edits).unwrap()).unwrap();
    assert_eq!(block, "=C:=C:\\work\0A=a\0B=b\0\0");
}

/// Argument zero as the C runtime gives it to a `wmain`.
fn wmain_argument_zero() -> OsString {
    use std::os::windows::ffi::OsStringExt as _;
    unsafe extern "C" {
        fn _configure_wide_argv(mode: std::ffi::c_int) -> std::ffi::c_int;
        fn __p___wargv() -> *mut *mut *mut u16;
        fn wcslen(text: *const u16) -> usize;
    }
    const UNEXPANDED: std::ffi::c_int = 1;
    // SAFETY: a runtime of our own process fills `__wargv` with NUL-terminated
    // strings that it never frees.
    let zero = unsafe {
        assert_eq!(_configure_wide_argv(UNEXPANDED), 0, "the arguments parse");
        let zero: *const u16 = **__p___wargv();
        std::slice::from_raw_parts(zero, wcslen(zero))
    };
    OsString::from_wide(zero)
}

/// Both a `wmain` and Rust's own reading of the command line.
#[test]
fn a_child_reads_argument_zero_as_it_was_given() {
    const OUT: &str = "RAL_TEST_ARGUMENT_ZERO";
    if let Some(out) = std::env::var_os(OUT) {
        let read = [
            wmain_argument_zero(),
            std::env::args_os().next().expect("one"),
        ];
        std::fs::write(out, read.map(|zero| zero.into_string().unwrap()).join("\n")).unwrap();
        return;
    }
    let test = "a_child_reads_argument_zero_as_it_was_given";
    let test = crate::test_helper::subprocess::exact_name(module_path!(), test);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("read");
    for zero in [
        "tool",
        r"C:\Program Files\a tool.exe",
        "a trailing\\",
        "two of them\\\\",
        "\u{1f389} \u{1d54f}",
    ] {
        let mut launch = Launch::new(std::env::current_exe().unwrap());
        launch.arg0(zero).args(["--exact", &test, "--nocapture"]);
        launch.env(OUT, &out);
        launch.stdin(StdioSpec::Null);
        launch.stdout(StdioSpec::Null).stderr(StdioSpec::Null);
        let scope = crate::process::SessionScope::default().child();
        let Ok(mut spawned) = launch.spawn(Placement::inherit(), &scope) else {
            panic!("the test binary starts as {zero:?}");
        };
        assert!(spawned.child.reap().unwrap().success(), "{zero:?}");
        let read = std::fs::read_to_string(&out).expect("the child ran the test");
        std::fs::remove_file(&out).unwrap();
        assert_eq!(read, format!("{zero}\n{zero}"));
    }
}
