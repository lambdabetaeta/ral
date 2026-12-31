---
generated_at_commit: e2342bcc9
generated_at_date: 2026-12-31
covers_paths: [core/src/shell/runtime.rs, core/src/shell/runtime/, core/src/shell/concurrency.rs, core/src/shell/concurrency/]
---

# Map: core / shell / runtime

**`shell/runtime/` holds evaluated runtime values, a shell's state partitioned by lifetime, and a run's fixed half beside it as the mooring, while `shell/concurrency/` holds a worker from birth to claim; this page points at their files.** `shell/runtime.rs` is the re-export facade (`Value`, `View`, `ListRef`, `MapRef`, `Env`, `Binding`); the machine that steps over them is [[map/core/evaluator|evaluator]], the compiler IR [[map/core/ir|ir]].

## Values

- `value.rs` — `Value` (evaluated data, `≤ 48` bytes, derives `Clone` in O(1) time and stack; only `Thunk` carries an `Env`; `Repr::Variant` holds `Option<Arc<Value>>` so bare tags allocate nothing; `Repr::Builtin` holds the `Arc<BuiltinEntry>` alone), `View`, `Value::{thunk, thunk_node, builtin, withheld}`, and thread-local `DISMANTLE_QUEUE` `Drop` queuing `Handle::Live` alongside other nesting representations with refcount-aware iterative spine peeling ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]], [[invariants/a-drop-costs-what-dies|a-drop-costs-what-dies]]).
- `value/list.rs` — `ListRef` over `Option<Arc<imbl::Vector<Value>>>` (`EMPTY_LIST` refcount-free; `cons`, `snoc`, small-side-push `concat` up to `SMALL_CONCAT = 64`, `suffix`, `alloc_addr`).
- `value/map.rs` — `MapRef` over `Option<Arc<imbl::OrdMap<Name, Value>>>` (`EMPTY_MAP` refcount-free; `insert_many` in `O(k log M)`, `alloc_addr`).
- `value/first_order.rs` — between `Value` and `FOValue`: iterative `FOValue::walk` and `FOValue::scrubbed`, `TryFrom<&Value>` refusing blocks and handles with `NotData`, and `Assemble for Value` (`From<FOValue> for Value`, last duplicate key wins; [[map/core/transport|transport]]).
- `env.rs` — `Env` (`≤ 16` bytes, `ThinArc` up to `SMALL = 8` else `imbl::GenericHashMap`, `Env::EMPTY` refcount-free), `Binding`, `Env::restrict` ([[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]).

## The shell

- `state/mod.rs` — `Shell` checkpoints its lexical `env`, `dynamic_env` and binding ledger. `io` and `scope` are loaned per run; `SessionState` holds the worker registry and binding ledger; `LocalState` holds audit, `worker_parent`, host-stack `machine_depth`, interactivity and stage membership. `Shell::sig` reads Σ from `session.runtime.sig`.
- `state/construct.rs` — `Runtime` (Σ, builtin table), `SessionImage`, `Terms` (carrying `ceiling_len` and `written_before` into a child), and `Shell::{construct, fresh, child_of}`. `console` gives a session the hook table and any startup terminal lease.
- `state/inherit.rs` — `Shell::child`, the one literal for thread children, and `spawn_worker` and `spawn_stage`, which take a `ThreadMooring` ([[invariants/a-same-thread-body-runs-in-the-callers-shell|a-same-thread-body-runs-in-the-callers-shell]]); what a marshalled child inherits is [[map/core/transport|transport]].
- `state/scope.rs` — lexical binding operations and persistent handler edits (`install_handler`, `remove_handler`, guarded by `assert_handler_edits_allowed`).
- `state/host.rs`, `state/dynamic_env.rs`, `state/cwd.rs` — host methods, environment and `Resolver` methods, and cwd. `state/dynamic_env.rs` implements `Datum` for `DynamicEnv<()>` ([[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- `state/checks.rs` — the adapter between the live `GrantStack` and `authority::guard`; `with_layer`, `push_session_capabilities`, `push_session_stack`, and `recorded_grants`, the narrowings above `ceiling_len`; the stack itself is `authority::policy` ([[map/core/authority|authority]]).
- `state/bindings.rs` — `BindingLedger`, the binding lease: it leases the names a session-mode `let` wrote since arming, and clones in O(1) into a run's checkpoint ([[internals/binding-leases|binding-leases]]).
- `state/hooks.rs` — `Hook`, checked against a `HookSignature` (event vocabulary `hook_events!`/`HookEvent`/`HookPayload`/`Guard` lives in `fact/hook.rs`, `HookName` in `fact/error/state.rs`, both re-exported through `shell::runtime`; [[map/repl/plugins|plugins]]).

## The mooring

- `mooring.rs` — `Mooring<'a>` holds the run-invariant state beside `&mut Shell` and borrows its optional `EnquiryHandler`. `Mooring::for_thread` builds a `ThreadMooring` with the session host, and neither the run's handler nor terminal authority; `ThreadMooring::into_mooring` makes the child-local `Mooring<'static>`. `Mooring::adrift` supports builtin calls outside runs. It also declares `EventSink` and `SessionHost`, which carry `Surfaced` (`fact/surfaced.rs`); `Mooring::surface`, the builtin's road, alone makes `Surfaced::Script`.
- The run that loans `io` and `scope` is `shell/run.rs` (`IoLoan`, `run_under`): [[internals/a-run-end-to-end|a-run-end-to-end]], [[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]].
- The terminal permit a mooring carries comes from the session's lease ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

## Workers

`shell/concurrency.rs` is the module root: private submodules, one re-exported path per item, and `legible_title`. `Handle` and `HandleInner` are `ral_core`'s; `WorkerEntry` is also named through `shell::runtime`. It imports neither the machine nor the builtins. The lifecycle is [[internals/workers|workers]]; the builtin rows over it are [[map/core/builtins|builtins]].

- `concurrency/handle.rs` — `Handle::Live(HandleInner)` and `Handle::Withheld`. `HandleInner` wraps one `Arc<HandleData>` and exposes `id`, `title`, `started` and `home`. `CompletionPermit` publishes the ending; `Sample` describes the observed state; `pins_live_work` serves binding leases.
- `concurrency/group.rs` — `WorkerParent` (parent scope and optional group), `WorkerGroup` (enrolment), `WorkerGroupOwner` and `WorkerGroupGuard` (teardown); `stop_and_drain`.
- `concurrency/compacting.rs` — the birth-ordered handle list that forgets consumed handles in amortised O(1).
- `concurrency/surface.rs` — `WorkerSurface`, a session worker's surface: each `Surfaced` handed to the session host as it happens, its end last; past the cap, one `Surfaced::Overflow` marks the cut.
- `concurrency/registry.rs` — `WorkerRegistry` and `WorkerRegistryHandle`, the per-session registry with its cap, retention and `Owned`/`Shared` teardown; `WorkerEntry` (`Owner`, `WorkerState`, `WorkerRow` live in `fact/worker.rs`; `DoneEvent`, `WatchEvent`, `ReapNotice` in `fact/surfaced.rs`).
- `concurrency/birth.rs` — `spawn_child`, which the machine's `spawn` and the `watch` builtin call with their bodies; `exit_worker_group`, the exit rule for gather and worker bodies.
- `concurrency/join.rs` — the claim: `join`, `await_handle`, `race`, `first_settled`.

## Beside the shell

- `signature.rs` — Σ, the natives and frozen prelude as typed bindings; `lookup` resolves ρ, then the prelude, then the natives. `visible` is each name in ρ, then the prelude's that nothing shadows.
- `close.rs` — `Value::close`, which denotes value syntax recursively into evaluated `Value`s (restricting ρ on thunks at formation; [[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]]), and `Value::close_argv`, which closes an argv, a spread contributing its list's elements.
- `coerce.rs`, `compare.rs` — argument decoders on `Value`; structural `equals` and `compare`. `Value::read_env` converts the rc or `within` environment to first-order data, then calls the `EnvVars` codec (`environ.rs`), which refuses duplicate keys, reserved names, and names and values that no program could be given, so a launch checks neither.
- `admit.rs` — `Site::admitted`, the boundary admission walk ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]).
- `handler.rs` — `HandlerFrame`, `HandlerLookup`; `Shell::lookup_handler` (`state/scope.rs`) searches the frames ([[internals/handler-dispatch|handler-dispatch]], [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- `flow.rs` — `Settled<T> = Result<T, Break>`; `Break` is a catchable `Error` or an `Escape` ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]], [[map/core/diagnostics|diagnostics]]).
- `error.rs`, `error/record.rs` — rendering of a runtime `Error` and minting `ErrorFact` (a boundary `WitnessSite` being a line when the witness lies in the same text as the failure) and the `ErrorRecord` `try` hands its handler.
- `audit.rs`, `audit/` — the `Audit` collector and observation fan-out ([[design/audit|audit]]).
- `exit_hints.rs` — the (command, status) table read while diagnosing a failure; `ExitHints::bundled` is the one in `exit-hints.txt` beside it.
- `walk.rs` — `Shell::admitted_walk` judges a directory walk's root by the live grant and returns an `AdmittedWalk` over `path::tree::Walk` ([[map/core/path|path]]). An unreadable root stops the walk; `AdmittedWalk::next` yields an unreadable entry beneath it as an `Err` item and goes on.
