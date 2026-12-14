# Tracing is build-gated

**Debug tracing exists only in debug builds; no environment variable turns it on.**

## Why

A runtime switch earns nothing: a developer who wants traces builds in debug, and a release user wants silence and gets it unconditionally. With one build-time gate there is no question of which switch is live. A debug build traces unconditionally, so a harness that spawns one must drain its stderr while waiting (`run_with_timeout`, `ral/tests/integration/common.rs`).

## Where

- `dbg_trace!` has two `macro_rules!` definitions, one per `cfg(debug_assertions)` arm (`core/src/io/terminal/stderr.rs`); the release arm type-checks its arguments and emits nothing.
- No other tracing path reads the environment. Not mechanically pinned by a test: a review rule.

## See also

[[map/core/diagnostics|diagnostics]]
