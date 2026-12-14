---
generated_at_commit: decc891c
generated_at_date: 2026-12-14
covers_paths: [core/src/builtin.rs, core/src/shell/builtins/, core/src/shell/builtins.rs, core/src/handle.rs, core/src/handle/, core/src/uutils.rs]
---

# Map: core / builtins

**A builtin is a manifest row binding a declared scheme to a Rust body; this page points at the row type, the manifest, the body modules and the bundled-tool table.** What a builtin is: [[design/builtins|builtins]]; how a name reaches one: [[design/name-resolution|name-resolution]].

## The row

- `builtin.rs` (crate root) — `BuiltinEntry`, a checker-facing `Decl` plus a `BuiltinBody`: `Static` and `Captured` take `(&[ValClos], &Mooring, &mut Shell)`, `Boundary` also the `Site` the checker solved at the call. `BuiltinTable` is a shell's installed set; `Runtime::install_set` (`shell/runtime/state/construct.rs`) seeds value rows as natives and argv rows as base handler frames.
- `typecheck/builtins.rs` — `Decl`, `Convention`, `TypeRule`, `Manifest`, `scheme::*`. `Convention::Value` carries a scheme factory; `Convention::Argv` fixes `[String] → Command` ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]); arity is read off the closed scheme ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- `BuiltinEntry::call_body` — the declared scheme, not the body, is authoritative: a row whose scheme settles at `Unit` answers `Unit` (asserted in debug builds).
- `BuiltinEntry::eta` — the η-expansion a forced value row enters ([[internals/evaluator-machine|evaluator-machine]]).

## The manifest (`shell/builtins.rs`)

- `builtin_registry!` expands each row (names, scheme, doc, body) into `CORE_BUILTINS`.
- `CORE_BASE_FRAMES` — the argv half; `echo` is its one row.
- `BOUNDARY_BUILTINS` — `from-json`, `from-jsonl`, `from-json-at`, `from-csv`, `env`; each admits its result against the call's `Site` through `Site::admitted` ([[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[invariants/only-a-boundary-decides-a-type|only-a-boundary-decides-a-type]]).
- `CORE_SETS` — `[CORE_BUILTINS, BOUNDARY_BUILTINS, CORE_BASE_FRAMES]`, listed by every `HostSurface` before its own sets.
- Host-installed rows outside `CORE_SETS`: `WATCH_BUILTIN` ([[invariants/a-host-lacks-what-it-cannot-run|a-host-lacks-what-it-cannot-run]]), `DETACH_BUILTIN` (Unix), `SURFACE_BUILTIN` (exarch installs the same body as `exarch-surface`).
- The control operators are machine forms, not rows ([[design/control-operators|control-operators]]).

## Bodies (`shell/builtins/`)

- `ambient.rs` — `cwd`, `args`, `user`, `home`, `nproc`, `env` ([[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]]).
- `codecs.rs` — the `from-*` and `to-*` codecs and `echo` ([[design/codecs|codecs]]).
- `collections.rs` (list combinators, `range`, `nth`), `predicates.rs` (`keys`, `has`), `strings.rs` (string, regex and coercion), `math.rs` (rounding); equality and order are `ValClos::equals` and `ValClos::compare`.
- `fs.rs` — the path predicates, `list-dir`, `file-info`, `glob`, `resolve-path`, `absolute-path`, `abbreviate-home`, `temp-dir`, `temp-file`; `with-temp-*` are the prelude's ([[map/core/prelude|prelude]]).
- `shell.rs` — `cd`. `misc.rs` — `clear`, `reset`, `fail`, `raise`, `exit`, `warn`, `ask`, `builtin_surface` ([[decisions/261105_the-error-record|the-error-record]]).
- `concurrency.rs`, `concurrency/{birth,eliminate}.rs` — `spawn`'s body, `watch`, `detach`, `await`, `poll`, `is-done`, `first-settled`, `race`, `cancel`, `workers`.
- `help.rs` — `help` and `explain`; `LANGUAGE_DOCS` is checked complete against the parser's keyword tables.
- `print.rs` — `Printable` and `REPL_PRINT_PARAMS` over the one printer, `data/print.rs`.
- `util.rs` — argument, IO and conversion helpers; `read_lines` is the one line reader.

## Worker handles

- `handle.rs` — a worker's handle state, published only by its sole completion permit. `handle/brood.rs` — where a birth hangs and who answers for it; `handle/compacting.rs` — the birth-ordered handle list that forgets consumed handles in amortised O(1); `handle/surface.rs` — a worker's surface, buffered until it settles, then handed once to the deferred sink. The lifecycle is [[internals/workers|workers]].

## Bundled tools (`uutils.rs`)

- `declare_coreutils!` (`cross` and `unix` lists, `COREUTILS_UNIX_ONLY_TOOLS`), `DIFFUTILS_TOOLS` (`cmp`, `diff`), `RIPGREP_TOOLS` (`rg`).
- `bundled_tools` (this build), `bundleable_tools` (any build), `bundled_name` and `bundled` (classify a head); `serve` is the `--ral-bundled-tool` entry, whose `invoke` dispatches over the three families.
- A bundled head is a `Program::Tool`, never a manifest row: it runs as a re-exec'd child ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]], [[invariants/ral-is-one-executable|ral-is-one-executable]]).
