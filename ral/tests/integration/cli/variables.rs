//! A scoped variable that no child can be given is refused before anything is made.

#![cfg(unix)]

use crate::common::{run, run_with_env};

#[test]
fn a_name_holding_an_equals_sign_is_refused() {
    let out = run(
        "variable_name",
        "within [env: [:, 'A=B': 'v']] { /usr/bin/printenv A }\n",
    );
    assert_ne!(out.status, 0, "{out:?}");
    assert_eq!(out.stdout, "", "{out:?}");
    assert!(out.stderr.contains("A=B"), "{out:?}");
}

#[test]
fn a_temporary_file_is_not_made_where_rm_could_not_start() {
    let tmp = tempfile::tempdir().unwrap();
    let out = run_with_env(
        "temp_nul",
        &[("TMPDIR", tmp.path().to_str().unwrap())],
        "within [env: [:, B: \"a\\u{0}b\"]] { with-temp-file { |p| return () } }\n",
    );
    assert_ne!(out.status, 0, "{out:?}");
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0, "{out:?}");
}
