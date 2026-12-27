---
generated_at_commit: 6c9cd2106937b7b4ad62801b165bd1dc46b52815
generated_at_date: 2026-12-23
covers_paths: [core/src/lib.rs, core/src/compile.rs, core/src/shell.rs, core/src/shell/boot.rs, core/src/shell/run.rs, core/src/shell/run/news.rs, core/src/shell/load.rs, core/src/host.rs, core/src/host/site.rs, core/src/host/test_support.rs, core/src/environ.rs, core/src/egress.rs, core/src/shell/run/tests.rs, core/src/fact.rs, core/src/fact/ending.rs, core/src/fact/fs.rs, core/src/fact/hook.rs, core/src/fact/observation.rs, core/src/fact/worker.rs, core/src/site.rs, core/src/sync.rs, core/src/sync/, core/src/text.rs, core/src/test_access.rs, core/src/test_helper.rs, core/src/test_helper/]
---

# Map: core (ral-core)

**`core/` is the `ral-core` crate, the language engine that `ral` and [[map/exarch|exarch]] embed; this hub names its crate-root interfaces and links one map page per subsystem.** Its top-level modules partition into ten ordered `STRATA` strictly below the runtime knot, and `process` names no `authority` path ([[invariants/core-is-layered|core-is-layered]]); core names no host builtin, `$EXARCH_` variable, or host failure taxonomy ([[invariants/core-names-no-host|core-names-no-host]]). An item is `pub` only where an outside crate names it, and tests reach internals through the feature-gated `core::test_access` ([[decisions/260909_pub-crate-by-default|pub-crate-by-default]]).

## Strata (bottom to top)

- `0 Apart`: `egress`, `prelude_manifest`, `role`, `site`, `text` — `1 Apart`: `sync`.
- `2 Knot(platform)`: `authority`, `data`, `diagnostic`, `environ`, `error`, `fact`, `host`, `io`, `own`, `path`, `process`, `source`, `syntax`, `ty`, `uutils`.
- `3 Apart`: `external_editor`, `ir`, `protocol` — `4 Apart`: `elaborator`, `typecheck` — `5 Apart`: `compile`.
- `6 Knot(runtime)`: `builtin`, `marshal`, `shell` — `7 Apart`: `engine` — `8 Apart`: `carrier` — `9 Apart`: `invocation`, `lib`.

## Crate-root interfaces

- `compile.rs` — `compile_and_typecheck` (parse, elaborate, typecheck to a `Toplevel`, or a `CompileError`, converting `elaborator::Refusal<UseRefusal>`) and `on_compile_stack`, which runs every recursive term walk on a large stack ([[invariants/a-term-walk-runs-on-the-compile-stack|a-term-walk-runs-on-the-compile-stack]]).
- `shell/boot.rs` — `HostSurface`, `boot_runtime`, `boot_shell` (a console-owning session), `BakedPrelude` and `bake_prelude` ([[map/core/prelude|prelude]]).
- `shell/run.rs` — `Shell::run` takes a `Run` or `RunRequest<'a>` and returns a `RunReport`. The request pairs a protocol run with local sinks and a borrowed enquiry handler. `RunStdin::Inherit` reads process stdin only in a console-owning session ([[internals/a-run-end-to-end|a-run-end-to-end]]); `shell/run/news.rs` words what a command left running.
- `shell/load.rs` — check-time module linking and the session entries `extend_session`, `stage_session`, `evaluate_closed`, returning `Result<_, LoadError>` (`Compile { context, rejection } | Run(Break)`) so static diagnostics are never erased ([[design/modules|modules]]).
- `host.rs`, `environ.rs` — `host` is the one reader of the process's environment, cwd, user, home and XDG bases; `environ` holds ral's rules over them (`EnvVars`, `Reserved`, `ChildEnv`). `host::withhold` hides a variable from every shell and its children.
- `egress.rs` — `Host` and `NetPolicy`, pure CONNECT destination data ([[design/egress|egress]]).
- `fact.rs` — the records ral reads back, each owning its encoding and its ral type: `fact/ending.rs` (`Ending`), `fact/fs.rs` (`DirEntry`, `FileInfo`), `fact/hook.rs` (`hook_events!`, `HookEvent`, `HookPayload`, `Guard`, each event's payload and result, among them `Line`, `Mark`, `CommandAt` and `Completion`, a key's `KeyPress` and `Next`, and the editor's `Keymap` and `InputMode` ([[map/repl/plugins|plugins]])), `fact/observation.rs` (`Observation`, the one record an observed effect takes on the surface, the audit trail and the protocol), `fact/worker.rs` (`Owner`, `WorkerState`, `WorkerRow`); `fact/error` is in [[map/core/diagnostics|diagnostics]].
- `text.rs` — leaf text primitives the whole tree shares: byte and character offsets, plurals, near-name suggestions, and the fuzzy `rank` and `rank_by` that ral's completer and exarch's pickers use.
- `site.rs`, `sync.rs` — the typed-site vocabulary and the lock-poison policy (`sync` names `site` alone; [[invariants/a-banned-call-is-exempt-only-at-a-typed-site|typed sites]], [[invariants/poison-is-ignored-unless-the-lock-restates-the-outside|poison]]).
- `lib.rs` — the module list and the host re-exports; `test_access.rs` and `test_helper/` are the test-only reach.
- `role.rs`, `invocation.rs` — process-role classification, mapped with [[map/repl/startup|startup]].

## Subsystems

- [[map/core/syntax|syntax]] — lexer, parser and the flat surface AST.
- [[map/core/elaboration|elaboration]] — the AST lowered to CBPV IR.
- [[map/core/ir|ir]] — the pure `Val`/`Comp` grammar.
- [[map/core/ty|ty]] — the type language as data.
- [[map/core/typecheck|typecheck]] — Algorithm J over a ranked graph unifier.
- [[map/core/prelude|prelude]] — `prelude.ral`, baked and seated.
- [[map/core/evaluator|evaluator]] — the CEK machine.
- [[map/core/diagnostics|diagnostics]] — spans, the `Error` value and rendering.
- [[map/core/builtins|builtins]] — builtin manifest rows and bodies.
- [[map/core/shell-state|shell-state]] — evaluated runtime values, a shell's state by lifetime, and the mooring.
- [[map/core/exec|exec]] — commands, pipelines and redirects.
- [[map/core/io|io]] — sinks, sources, edges and the terminal.
- [[map/core/process|process]] — launch, groups, reaping, cancellation.
- [[map/core/engine-protocol|engine-protocol]] — engine, frame algebra and carriers.
- [[map/core/transport|transport]] — marshalling, first-order data and framing.
- [[map/core/authority|authority]] — grants, policy and the in-process guard.
- [[map/core/path|path]] — the walk, handles and identity.
- [[map/core/sandbox|sandbox]] — the OS projection of a grant per platform.

Siblings: [[map/repl|repl]] is the `ral` binary over this engine, [[map/exarch|exarch]] the agent. The formal account is `docs/SPEC.md`.
