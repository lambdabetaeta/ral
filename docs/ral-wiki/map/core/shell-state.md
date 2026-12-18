---
generated_at_commit: a31af0f9
generated_at_date: 2026-12-18
covers_paths: [core/src/shell/runtime.rs, core/src/shell/runtime/, core/src/shell/concurrency.rs, core/src/shell/concurrency/]
---

# Map: core / shell / runtime

**`shell/runtime/` holds evaluated runtime values, a shell's state partitioned by lifetime, and a run's fixed half beside it as the mooring, while `shell/concurrency/` holds a worker from birth to claim; this page points at their files.** `shell/runtime.rs` is the re-export facade (`Value`, `View`, `ListRef`, `MapRef`, `Env`, `Binding`; [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]); the machine that steps over them is [[map/core/evaluator|evaluator]], the compiler IR [[map/core/ir|ir]].

## Values

- `value.rs` — `Value` (evaluated data, `≤ 48` bytes, derives `Clone` in O(1) time and stack; only `Thunk` carries an `Env`; `Repr::Variant` holds `Option<Arc<Value>>` so bare tags allocate nothing; `Repr::Builtin` holds `Option<Arc<[Value]>>`), `View`, `Value::{thunk, thunk_node, builtin, partial_builtin, withheld}`, and thread-local `DISMANTLE_QUEUE` `Drop` queuing `Handle::Live` alongside other nesting representations with refcount-aware iterative spine peeling ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]], [[invariants/a-drop-costs-what-dies|a-drop-costs-what-dies]]).
- `value/list.rs` — `ListRef` over `Option<Arc<imbl::Vector<Value>>>` (`EMPTY_LIST` refcount-free; `cons`, `snoc`, small-side-push `concat` up to `SMALL_CONCAT = 64`, `prefix`, `suffix`, `alloc_addr`).
- `value/map.rs` — `MapRef` over `Option<Arc<imbl::OrdMap<Name, Value>>>` (`EMPTY_MAP` refcount-free; `insert_many` in `O(k log M)`, `alloc_addr`).
- `value/first_order.rs` — between `Value` and `FOValue`: iterative `FOValue::walk` and `FOValue::scrubbed`, `TryFrom<&Value>` refusing blocks and handles with `NotData`, and `Assemble for Value` (`From<FOValue> for Value`, last duplicate key wins; [[map/core/transport|transport]]).
- `env.rs` — `Env` (`≤ 16` bytes, `ThinArc` up to `SMALL = 8` else `imbl::GenericHashMap`, `Env::EMPTY` refcount-free), `Binding`, `Env::restrict` ([[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]).

## The shell

- `state/mod.rs` — `Shell` partitions its fields by lifetime: `env` and `context` cross evaluation boundaries and are what a run checkpoints, together with the binding ledger that annotates `env`; `io` and `scope` are a run's loan, `session` (`SessionState`) outlives every run and holds the worker roster and the binding ledger, and `local` (`LocalState`) is this thread's own: audit, cradle, `machine_depth` (nested [[map/core/evaluator|machines]] on the host stack, not ral calls), interactivity and stage membership ([[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]). Σ is `session.runtime.sig`, read through `Shell::sig`. Fields are `pub(crate)`; hosts use the verbs below.
- `state/construct.rs` — `Runtime` (Σ, builtin table, base handler layer), `Image`, `Terms` (carrying `ceiling_len` into a child), `Console` (the hook table and the startup terminal lease a console-owning session holds), and `Shell::construct`, the one session literal; `Shell::fresh` and `Shell::child_of` use it.
- `state/inherit.rs` — `Shell::child`, the one literal for thread children ([[invariants/a-same-thread-body-runs-in-the-callers-shell|a-same-thread-body-runs-in-the-callers-shell]]); what a marshalled child inherits is [[map/core/transport|transport]].
- `state/host.rs`, `state/scope.rs`, `state/context.rs`, `state/cwd.rs` — the host verbs, scoped installs, env and `Resolver` verbs, and the cwd cell ([[decisions/260925_within-dir-is-local-state|within-dir-is-local-state]], [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- `state/checks.rs` — the adapter between the live `GrantStack` and `authority::guard`; `with_layer`, `push_session_capabilities`, `meet_session_capabilities`, and `recorded_grants`, the narrowings above `ceiling_len`; the stack itself is `authority::policy` ([[map/core/authority|authority]]).
- `state/bindings.rs` — `BindingLedger`, the binding lease: it leases the names a session-mode `let` wrote since arming, and clones in O(1) into a run's checkpoint ([[internals/binding-leases|binding-leases]]).
- `state/hooks.rs` — `HookTable`, `HookEntry` and `HookSig` (event vocabulary `hook_events!`/`HookEvent`/`HookPayload`/`Guard` lives in `fact/hook.rs`, `HookName`/`Namespace` in `protocol.rs`, both re-exported through `shell::runtime`; [[map/repl/plugins|plugins]]).
- `state/notice.rs`, `state/json.rs` — ready-boundary notices; the serialized context.

## The mooring

- `mooring.rs` — `Mooring`: what a run fixes, passed as `&Mooring` beside `&mut Shell`. It holds the surface sink, deferred sink, desk, `home` scope, cleanup grace, worker cap and title policy, and `TerminalAccess`. `Mooring::for_thread` builds a worker's or stage's; `Mooring::adrift` runs a builtin body outside any run.
- The run that loans `io` and `scope` is `shell/run.rs` (`IoLoan`, `run_under`): [[internals/a-run-end-to-end|a-run-end-to-end]], [[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]].
- The terminal permit a mooring carries comes from the session's lease ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

## Workers

`shell/concurrency.rs` is the module root: private submodules, one re-exported path per item, and `legible_title`. `Handle` and `HandleInner` are `ral_core`'s; `DoneEvent`, `Owner`, `ReapCause`, `ReapNotice`, `WatchEvent` and `WorkerEntry` are also named through `shell::runtime`. It imports neither the machine nor the builtins. The lifecycle is [[internals/workers|workers]]; the builtin rows over it are [[map/core/builtins|builtins]].

- `concurrency/handle.rs` — `Handle` (`Live` or `Withheld`), `HandleInner` and its state, published only by its sole `CompletionPermit`; `Sample`, `pins_live_work`, and `From<Sample<()>> for HandleStatus`.
- `concurrency/brood.rs` — `Cradle`, where a birth hangs; `Brood`, `BroodOwner` and `BroodGuard`, who answers for it; `stop_and_drain`.
- `concurrency/compacting.rs` — the birth-ordered handle list that forgets consumed handles in amortised O(1).
- `concurrency/surface.rs` — `DeferredSurface`, a worker's surface buffered until it settles, then handed once to the deferred sink.
- `concurrency/registry.rs` — `WorkerRegistry` and `Roster`, the per-session directory with its cap, retention and teardown; `WorkerEntry`, `DoneEvent`, `WatchEvent`, `ReapNotice` (`Owner`, `WorkerState`, `WorkerRow` live in `fact/worker.rs`).
- `concurrency/birth.rs` — `spawn_child`, which the machine's `spawn` and the `watch` builtin call with their bodies; `exit_brood`, the exit rule a gather and a worker's base share.
- `concurrency/join.rs` — the claim: `join`, `await_handle`, `race`, `first_settled`, `outlive`.

## Beside the shell

- `signature.rs` — Σ, the natives and frozen prelude as typed bindings; `lookup` resolves ρ, then the prelude, then the natives. `union.rs` reads ρ together with the prelude.
- `close.rs` — `Value::close`, which denotes value syntax recursively into evaluated `Value`s (restricting ρ on thunks at formation; [[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]), and `Value::close_argv`, which closes an argv, a spread contributing its list's elements.
- `coerce.rs`, `compare.rs` — argument decoders on `Value`, including `EnvVars::decode`; structural `equals` and `compare`.
- `admit.rs` — `Site::admitted`, the boundary admission walk ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]).
- `handler.rs` — `HandlerStack`, `HandlerFrame`, `HandlerEntry` ([[internals/handler-dispatch|handler-dispatch]], [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- `flow.rs` — `Settled<T> = Result<T, Break>`; `Break` is a catchable `Error` or an `Escape` ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]], [[map/core/diagnostics|diagnostics]]).
- `error.rs`, `error/record.rs` — rendering of a runtime `Error` and minting `ErrorFact` (resolving boundary `WitnessSite` by `FileId`) and the `ErrorRecord` `try` hands its handler ([[decisions/261105_the-error-record|the-error-record]]).
- `audit.rs`, `audit/` — the `Audit` collector and observation fan-out ([[design/audit|audit]]).
- `exit_hints.rs` — the (command, status) table read while diagnosing a failure.
- `walk.rs` — `Shell::admitted_walk` judges a directory walk's root by the live grant and returns an `AdmittedWalk` over `path::tree::Walk` ([[map/core/path|path]]). An unreadable root stops the walk; `AdmittedWalk::next` yields an unreadable entry beneath it as an `Err` item and goes on.
