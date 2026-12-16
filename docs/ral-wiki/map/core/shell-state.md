---
generated_at_commit: a75f09f6
generated_at_date: 2026-12-15
covers_paths: [core/src/shell/runtime.rs, core/src/shell/runtime/, core/src/shell/concurrency.rs, core/src/shell/concurrency/]
---

# Map: core / shell / runtime

**`shell/runtime/` holds a shell's state partitioned by lifetime, with a run's fixed half beside it as the mooring, and `shell/concurrency/` holds a worker from birth to claim; this page points at their files.** `shell/runtime.rs` is the re-export facade. The value types (`ValClos`, `Env`) are in `core/src/ir/` ([[map/core/ir|ir]], [[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]]); the machine that steps over them is [[map/core/evaluator|evaluator]].

## The shell

- `state/mod.rs` — `Shell` partitions its fields by lifetime: `env` and `context` cross evaluation boundaries and are what a run checkpoints, together with the binding ledger that annotates `env`; `io` and `scope` are a run's loan, `session` (`SessionState`) outlives every run and holds the worker roster and the binding ledger, and `local` (`LocalState`) is this thread's own: audit, cradle, `machine_depth` (nested [[map/core/evaluator|machines]] on the host stack, not ral calls), interactivity and stage membership ([[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]). Σ is `session.runtime.sig`, read through `Shell::sig`. Fields are `pub(crate)`; hosts use the verbs below.
- `state/construct.rs` — `Runtime` (Σ, builtin table, base handler layer), `Image`, `Terms`, and `Shell::construct`, the one session literal; `Shell::root` and `Shell::child_of` use it.
- `state/inherit.rs` — `Shell::child`, the one literal for thread children ([[invariants/a-same-thread-body-runs-in-the-callers-shell|a-same-thread-body-runs-in-the-callers-shell]]); what a marshalled child inherits is [[map/core/transport|transport]].
- `state/host.rs`, `state/scope.rs`, `state/context.rs`, `state/cwd.rs` — the host verbs, scoped installs, env and `Resolver` verbs, and the cwd cell ([[decisions/260925_within-dir-is-local-state|within-dir-is-local-state]], [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- `state/checks.rs` — the adapter between the live `GrantStack` and `authority::guard`, and `with_layer`; the stack itself is `authority::policy` ([[map/core/authority|authority]]).
- `state/bindings.rs` — `BindingLedger`, the binding lease: it leases the names a session-mode `let` wrote since arming, and clones in O(1) into a run's checkpoint ([[internals/binding-leases|binding-leases]]).
- `state/hooks.rs` — the hook table, plugin ledger and the `hook_events!` rows shared with the checker ([[map/repl/plugins|plugins]]).
- `state/notice.rs`, `state/json.rs` — ready-boundary notices; the serialized context.

## The mooring

- `mooring.rs` — `Mooring`: what a run fixes, passed as `&Mooring` beside `&mut Shell`. It holds the surface sink, deferred sink, desk, `home` scope, cleanup grace, worker cap and title policy, and `TerminalAccess`. `Mooring::for_thread` builds a worker's or stage's; `Mooring::adrift` runs a builtin body outside any run.
- The run that loans `io` and `scope` is `shell/run.rs` (`IoLoan`, `run_under`): [[internals/a-run-end-to-end|a-run-end-to-end]], [[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]].
- The terminal permit a mooring carries comes from the session's lease ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

## Workers

`shell/concurrency.rs` is the module root: private submodules, one re-exported path per item, and `legible_title`. `Handle` and `HandleInner` are `ral_core`'s; `DoneEvent`, `Owner`, `ReapCause`, `ReapNotice`, `WatchEvent` and `WorkerEntry` are also named through `shell::runtime`. It imports neither the machine nor the builtins. The lifecycle is [[internals/workers|workers]]; the builtin rows over it are [[map/core/builtins|builtins]].

- `concurrency/handle.rs` — `Handle` (`Live` or `Withheld`), `HandleInner` and its state, published only by its sole `CompletionPermit`; `Sample`, `pins_live_work`.
- `concurrency/brood.rs` — `Cradle`, where a birth hangs; `Brood`, `BroodOwner` and `BroodGuard`, who answers for it; `stop_and_drain`.
- `concurrency/compacting.rs` — the birth-ordered handle list that forgets consumed handles in amortised O(1).
- `concurrency/surface.rs` — `DeferredSurface`, a worker's surface buffered until it settles, then handed once to the deferred sink.
- `concurrency/registry.rs` — `WorkerRegistry` and `Roster`, the per-session directory with its cap, retention and teardown; `WorkerEntry`, `Owner`, `DoneEvent`, `WatchEvent`, `ReapNotice`.
- `concurrency/birth.rs` — `spawn_child`, which the machine's `spawn` and the `watch` builtin call with their bodies; `exit_brood`, the exit rule a gather and a worker's base share.
- `concurrency/join.rs` — the claim: `join`, `await_handle`, `race`, `first_settled`, `outlive`.

## Beside the shell

- `signature.rs` — Σ, the natives and frozen prelude as typed bindings; `lookup` resolves ρ, then the prelude, then the natives. `union.rs` reads ρ together with the prelude.
- `close.rs` — `ValClos::close`, which restricts ρ at formation ([[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]), and `ValClos::close_argv`, which closes an argv, a spread contributing its list's elements.
- `coerce.rs`, `compare.rs` — argument decoders on `VClosRef`, including `EnvVars::decode`; structural `equals` and `compare`.
- `admit.rs` — `Site::admitted`, the boundary admission walk ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]).
- `handler.rs` — `HandlerStack`, `HandlerFrame`, `HandlerEntry` ([[internals/handler-dispatch|handler-dispatch]], [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- `flow.rs` — `Settled<T> = Result<T, Break>`; `Break` is a catchable `Error` or an `Escape` ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]], [[map/core/diagnostics|diagnostics]]).
- `error.rs`, `error/record.rs` — rendering of a runtime `Error` and minting the record `try` hands its handler ([[decisions/261105_the-error-record|the-error-record]]).
- `audit.rs`, `audit/` — the `Audit` collector and observation fan-out ([[design/audit|audit]]).
- `exit_hints.rs` — the (command, status) table read while diagnosing a failure.
- `walk.rs` — `Shell::admitted_walk` and `Shell::walk_beneath` judge a directory walk's root by the live grant and return an `AdmittedWalk` over `path::tree::Walk` ([[map/core/path|path]]). An unreadable root stops the walk; `AdmittedWalk::next` yields an unreadable entry beneath it as an `Err` item and goes on.
