# Core's low modules stay below the shell

**Production code in core's low modules (`authority`, `data`, `egress`, `environ`, `fact`, `host`, `io`, `own`, `path`, `process`) names no path into `shell`.**

## Why

Lower modules exchange domain data: environment overlays, observations, cancellations, authority refusals. The shell interprets them as runtime values, errors and escapes, so interpretation never leaks downward. Cycles among the lower modules are permitted, except `process → authority`; this is a boundary, not a DAG. That `authority` can print a grant without the shell follows from the same boundary ([[invariants/a-grant-has-one-outward-form|a grant has one outward form]]).

## Where

- Pinned by `core_below_shell_names_no_shell_path` in `lint/tests/arch/core_layering.rs`: no production `crate::shell` path, nor `super::` path reaching it, in the ten modules of `BELOW_SHELL`. The crate root re-exports shell items (`Shell`, `Error`, ...), so `crate::Shell` is a shell path too; the test reads that set from the `pub use shell::` lines of `lib.rs`.
- The test reads paths, not the dependency graph: a dependency through a module outside the list is not caught. Documentation links and test-only fixtures are not production dependencies.
- `process` names no `authority` path either: mechanism below, decisions above. The sandbox hands down a jail's `Network`, the compiled deny-set and an AppContainer token (`process_names_no_authority_path`, the same test file; it skips `tests` and `*_tests` modules).
- The lints' failure messages name this page; the slug is fixed.

## See also

[[map/core|core]], [[map/core/authority|authority]], [[internals/cancellation|cancellation]]
