# Nothing launches unjudged

**A launch takes its program only from an `Admitted`, and only `GrantStack::admit` mints one.**

## Why

The guard's verdict is then a value the launcher must hold, not a check it may forget: no code path runs a program the stack did not judge on both the exec table and what running reads. The projection is folded for the program the stack admitted.

## Where

- `Admitted { program }` has a private field, constructed only in `GrantStack::admit`; `into_program` is `pub(in crate::authority)` (`core/src/authority/policy/exec.rs`).
- `Confinement::of` takes `&Admitted` and `ProgramImage::from` consumes one (`core/src/authority/sandbox/launch.rs`); `SandboxProjection::of` takes the admission (`core/src/authority/sandbox/projection.rs`).
- Structural: the private field is the enforcement; no test pins it.

## See also

[[internals/exec-judgment|exec-judgment]], [[invariants/a-launch-execs-the-path-it-judged|a-launch-execs-the-path-it-judged]].
