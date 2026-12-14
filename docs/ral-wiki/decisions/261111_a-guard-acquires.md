---
status: active
amended_by: [decisions/261105_the-error-record, decisions/261112_runtime-values-are-value-closures]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [Frame::Acquire, Frame::Guard, Frame::Cleanup, guard_release, exit_case, ExitCase, Shell::shield, Scope::shielded, would_run, spawn_child, launch_thread_stage]
---

# A guard acquires

**`guard ACQUIRE BODY RELEASE` owns acquisition and release as one shielded extent; release observes the body's ending but cannot consume it, and a release that fails pre-empts.**

## Context

- **The acquisition window must belong to the operator.** In `let t = temp-dir; guard …`, a cancellation between creation and frame installation leaks the directory. Step-boundary polling makes that window routine under exarch's wall timeouts. Haskell's `bracket` masks acquisition for the same reason.
- **Rollback needs the ending.** Immutable bindings cannot remember whether to remove a staging file on failure, exit or Ctrl-C. A release that inspects the ending expresses that in one `case`, as `generalBracket` does. Unlike Python's `__exit__`, returning a value cannot suppress the ending.
- **A cleanup whose failure is only prose is unreported.** A release that commits a file or unmounts a directory does work the program depends on; if its failure went to stderr and the body's result stood, the exit status said success, `try` could not catch it and `audit` recorded nothing.
- **Creation must not precede a predictable removal refusal.** `temp-*` needs write authority, but `rm` also needs exec admission, so a grant omitting `rm` would create a path, refuse its release and leak it.

## Decision

- **Shape.** The body takes the resource; the release takes the resource and the ending. A resource-less guard is `guard { () } { |_| … } { |_ _| … }`. The result is the body's value; acquisition and release do not change its grade. The acquisition binds as `let` does ([[design/capture|capture]]): `guard { mktemp -d } { |d| … } …` gives `d` the captured path.
- **The ending is an `ExitCase`.** The evaluator builds `ExitCase<ErrorFact>` (`exit_case`) and hands the release its record projection, typed `ExitCase<ErrorRecord>`: `` `ok | `err record | `exited Int | `stopped CancelCause ``. `ok` is nullary and the body's value is not passed. A panic runs no release, so `ExitCase` is its own type rather than an `Ending` projection ([[design/endings|endings]]).
- **A release cannot consume the ending.** A returning release discards its value and restores the body's outcome; a halting release replaces it, whichever kinds the two are ([[invariants/a-release-cannot-consume-the-ending|a release cannot consume the ending]]). Log-and-continue is the caller's to spell: `try` inside the release reports and carries on, `attempt` swallows.
- **One shield, one budget.** `guard` polls once on entry, so a pending stop runs no acquisition. Acquisition and release each run under `Shell::shield(cleanup_grace)`, masking every stop but `Aborted` until the earliest strike above plus the grace ([[invariants/a-strike-buys-one-grace|a strike buys one grace]], [[internals/cancellation|cancellation]] §shield). Acquisition beyond the grace is stopped and runs no release; one finishing near the deadline can leave the release stopped at its first command. Either may leak what it held.
- **The release is installed before the body polls.** `Frame::Acquire` restores the scope, pushes `Frame::Guard` and calls the body with no poll between, so a stop struck during acquisition ends the body only once the release is secured ([[invariants/a-guard-installs-release-before-the-body-polls|a guard installs release before the body polls]]).
- **Room is reserved before acquiring.** Entry checks room for the deepest release stack (`Cleanup` and two `Arg`s), so a later reservation is an assertion, never a fallible exit while holding the resource.
- **The shield is owned, not inherited.** Pipeline stages (parented under the current scope), external children, nested machines and the workers of a `gather` opened inside acquisition or release are masked with it. A worker born into an outside owner (an enclosing `gather`, a worker's body, the session) hangs under that owner's scope and is not. Work to be masked is delegated through an inside owner: `guard { gather { let h = spawn { … }; await $h } } { |r| … } { |r _| … }`.
- **The shield is cooperative.** The terminal's SIGINT still reaches external children; a child dying of it under the mask is a process failure (`signaled 2`), not a masked stop, and if it halts acquisition no release runs.
- **`temp-*` requires `rm` before creating.** `would_run` resolves and admits `rm` exactly as the external command would, without launching it, and preserves its refusal (not-found 127 or a grant denial) with one hint naming why a temporary path needs `rm`. `with-temp-dir` and `with-temp-file` are prelude functions over `guard`, releasing with `rm -rf` and `rm -f`; a worker using the path belongs inside a `gather` in the body.
- **`guard` is syntax** because its extent needs a machine frame; a function over thunks cannot supply one in tail position, and a native would re-enter `machine::apply` and meet the nested-machine limit ([[design/control-operators|control operators]]).

## Rejected

- **A grace counted from the cleanup's start, or one per node.** Each successive finaliser gets a fresh grace, and nested nodes give a bound of `wall + depth × grace`.
- **Birth-place masking:** shielding the worker's owner scope too. A node's ancestry is fixed at birth, so a worker outliving the extent would keep the mask for life, ordinary work started in acquisition would ignore Ctrl-C for the grace, and stop response would depend on birthplace. Haskell's `forkIO` inherits its mask and needs `forkIOWithUnmask` to undo it.
- **A cleanup's failure to stderr with the body's result standing.** The failure is unreportable, and an escape raised in the cleanup already propagated, since discarding a stop orphans a process group.
- **A suppressing release** (return a value to swallow the ending), as Python's `__exit__`.
- **A second release shape for resource-less guards.** One arity is enough.

## Where

- `core/src/shell/evaluator/machine.rs`: `Frame::Acquire`, `Frame::Guard`, `Frame::Cleanup`, `Stack::guard_release`, `exit_case`.
- `core/src/fact/ending.rs`: `ExitCase`; `core/src/typecheck/generate/control.rs`: the guard rule and `ExitCase::<ErrorRecord>::ty()`.
- `core/src/process/cancel.rs`: `Scope::shielded`, `resolve`; `core/src/shell/runtime/state/mod.rs`: `Shell::shield`.
- `core/src/shell/exec/command.rs`: `would_run`; `core/src/shell/builtins/fs.rs`: `require_rm`; `core/src/shell/prelude.ral`: `with-temp-dir`, `with-temp-file`.
- `core/src/shell/exec/pipeline/thread.rs`: `launch_thread_stage`; `core/src/shell/builtins/concurrency/birth.rs`: `spawn_child`.
- Pinned by `a_cleanups_fail_pre_empts_an_exit` (core/tests/integration/api/escapes.rs), `a_stop_pending_at_guard_entry_runs_no_acquire`, `an_acquire_struck_within_grace_installs_release_before_the_body_polls`, `nested_cleanups_share_one_grace`, `successive_cleanups_share_one_grace`, `an_abort_passes_a_cleanup` (core/src/shell/run/tests.rs).

See [[design/failure|failure]] and [[internals/evaluator-machine|the machine]]. User contract: `docs/SPEC.md` §8.7.
