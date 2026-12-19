//! Bundled `coreutils` tools under the public run entry: captured output,
//! scoped working directory, and byte stages run as direct children.

#![cfg(feature = "coreutils")]

use crate::common::must_succeed;
#[cfg(unix)]
use ral_core::Value;
use ral_core::View;

#[cfg(unix)]
fn must_fail(input: &str) {
    assert!(
        crate::common::eval(input).is_err(),
        "should fail: {input:?}"
    );
}

#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn bundled_uutils_capture_honours_scoped_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let script = format!(
        "within [dir: '{}'] {{ let out = pwd\nreturn $out }}",
        dir.path().display()
    );
    let value = must_succeed(&script);
    let View::String(output) = value.view() else {
        panic!("expected pwd output string");
    };
    assert_eq!(
        std::fs::canonicalize(output.as_str()).unwrap(),
        dir.path().canonicalize().unwrap()
    );
}

#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn bundled_uutils_capture_completes_with_buffer_sink() {
    let out = must_succeed("let out = ls -lah\nreturn $out");
    match out.view() {
        View::String(s) => assert!(!s.is_empty()),
        other => panic!("expected captured ls output, got {other:?}"),
    }
}

/// Capture the bytes emitted by bundled `wc -l` in a pipeline.
#[cfg(unix)]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn captures_output_from_a_bundled_pipeline_stage() {
    assert_eq!(
        must_succeed("!{printf 'a\\nb\\nc\\nd\\n' | wc -l | from-string}"),
        Value::string("4\n"),
        "a bundled `wc -l` over four lines must emit `4`, recovered through \
         the byte-to-value `from-string` edge"
    );
}

#[cfg(unix)]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn a_bundled_pipeline_stage_propagates_a_failed_exit() {
    must_fail("printf 'a\\nb\\n' | wc /nonexistent/path");
}
