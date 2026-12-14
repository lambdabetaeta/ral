---
generated_at_commit: decc891c
generated_at_date: 2026-12-14
covers_paths: [core/src/shell/runtime.rs, core/src/shell/runtime/]
---

# Map: core / shell / runtime

**`shell/runtime/` holds a shell's state partitioned by lifetime, with a run's fixed half beside it as the mooring; this page points at its files.** `shell/runtime.rs` is the re-export facade. The value types (`ValClos`, `Env`) are in `core/src/ir/` ([[map/core/ir|ir]], [[decisions/261112_runtime-values-are-value-closures|runtime-values-are-value-closures]]); the machine that steps over them is [[map/core/evaluator|evaluator]].

## The shell

- `state/mod.rs` — `Shell` partitions its fields by lifetime: `env` and `context` cross evaluation boundaries, `io` and `scope` belong to one run, `session` survives every run, `local` is host-local, and `sig` is never written after boot ([[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]). Fields are `pub(crate)`; hosts use the verbs below.
- `state/construct.rs` — `Runtime` (Σ, builtin table, base handler layer), `Image`, `Terms`, and `Shell::construct`, the one session literal; `Shell::root` and `Shell::child_of` use it.
- `state/inherit.rs` — `Shell::child`, the one literal for thread children ([[invariants/a-same-thread-body-runs-in-the-callers-shell|a-same-thread-body-runs-in-the-callers-shell]]); what a marshalled child inherits is [[map/core/transport|transport]].
- `state/host.rs`, `state/scope.rs`, `state/context.rs`, `state/cwd.rs` — the host verbs, scoped installs, env and `Resolver` verbs, and the cwd cell ([[decisions/260925_within-dir-is-local-state|within-dir-is-local-state]], [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- `state/checks.rs` — the adapter between the live `GrantStack` and `authority::guard`, and `with_layer`; the stack itself is `authority::policy` ([[map/core/authority|authority]]).
- `state/workers.rs` — the per-session worker roster, retention and cradle; the lifecycle is [[internals/workers|workers]].
- `state/bindings.rs` — `BindingLedger`, the binding lease ([[internals/binding-leases|binding-leases]]).
- `state/hooks.rs` — the hook table, plugin ledger and the `hook_events!` rows shared with the checker ([[map/repl/plugins|plugins]]).
- `state/notice.rs`, `state/json.rs` — ready-boundary notices; the serialized context.

## The mooring

- `mooring.rs` — `Mooring`: what a run fixes, passed as `&Mooring` beside `&mut Shell`. It holds the surface sink, deferred sink, desk, `home` scope, cleanup grace, worker cap and title policy, and `TerminalAccess`. `Mooring::for_thread` builds a worker's or stage's; `Mooring::adrift` runs a builtin body outside any run.
- The run that loans `io` and `scope` is `shell/run.rs` (`IoLoan`, `run_under`): [[internals/a-run-end-to-end|a-run-end-to-end]], [[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]].
- The terminal permit a mooring carries comes from the session's lease ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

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
