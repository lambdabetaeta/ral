# A host lacks what it cannot run

**A builtin a host cannot honour is absent from that host's table, not present and refused at call time.**

## Why

- A refused builtin still resolves and typechecks, then always fails at run time: the table promises what the host cannot keep.
- An absent name is an ordinary unknown name: a bare head that is no binding, builtin or handler resolves as an external program.
- `watch` streams lines past the run that spawned it, so a host whose output capture ends with each run (exarch) omits it; the ral hosts install it. `detach` exists only on Unix.
- The implementation stays in core; only registration is the host's.

## Where

- `WATCH_BUILTIN` and `DETACH_BUILTIN` live outside `CORE_BUILTINS`, the latter only under `cfg(unix)` (`core/src/shell/builtins.rs`); the ral hosts install `WATCH_BUILTIN` (`ral/src/startup.rs`), exarch installs `DETACH_BUILTIN` (`exarch/src/boot.rs`).
- Presence is pinned by `watched_lines_surface_one_by_one` (`core/src/shell/builtins/concurrency/tests.rs`). Absence is by construction: no test asserts it.

## See also

[[design/builtins|builtins]], [[internals/workers|workers]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.5.
