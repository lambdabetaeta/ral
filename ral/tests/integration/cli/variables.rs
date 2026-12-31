//! A scoped variable that no program can be given is refused before the body runs.

#![cfg(unix)]

use crate::common::run;

#[test]
fn a_variable_no_program_can_be_given_is_refused_before_the_body() {
    for (tag, pair) in [
        ("equals", "'A=B': 'v'"),
        ("empty", "'': 'v'"),
        ("nul_name", "\"a\\u{0}b\": 'v'"),
        ("nul_value", "B: \"a\\u{0}b\""),
    ] {
        let out = run(tag, &format!("within [env: [:, {pair}]] {{ echo ran }}\n"));
        assert_ne!(out.status, 0, "{out:?}");
        assert_eq!(out.stdout, "", "{out:?}");
        assert!(out.stderr.contains("environment variable"), "{out:?}");
    }
}
