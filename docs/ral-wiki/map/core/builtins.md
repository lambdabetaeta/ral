---
generated_at_commit: 4e64d7411ab17b63e947b94c2dd2862d7e526416
generated_at_date: 2026-12-27
covers_paths: [core/src/builtin.rs, core/src/shell/builtins/, core/src/shell/builtins.rs, core/src/uutils.rs]
---

# Map: core / builtins

**A builtin is a manifest row binding a declared scheme to a Rust body; this page points at the row type, the manifest, the body modules and the bundled-tool table.** What a builtin is: [[design/builtins|builtins]]; how a name reaches one: [[design/name-resolution|name-resolution]].

## The row

- `builtin.rs` (crate root) — `BuiltinEntry`, a checker-facing `Decl` plus a `BuiltinBody`: `Static` and `Captured` take `(&[Value], &Mooring<'_>, &mut Shell)`, `Boundary` also the `Site` the checker solved at the call. `BuiltinTable` is a shell's installed set; `Runtime::install_set` (`shell/runtime/state/construct.rs`) also installs its value builtins in the signature; `BuiltinTable::argv_builtin` finds an argv builtin. The machine checks arguments against the argv row's `ArgvAdmits` rule.
- `typecheck/builtins.rs` — `Decl`, `Convention`, `TypeRule`, `Manifest`, `scheme::*`. `Convention::Value` carries a scheme factory; `BuiltinEntry::argv` sets `Convention::Argv`, with type `[String] → Command` ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]); arity is read off the closed scheme ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- `BuiltinEntry::run` — runs the body in its own call frame, polling first; the body may re-enter the machine. The declared scheme, not the body, is authoritative: a row whose scheme settles at `Unit` answers `Unit` (asserted in debug builds).

## The manifest (`shell/builtins.rs`)

- `builtin_registry!` expands each row (names, scheme, doc, body) into `CORE_BUILTINS`.
- `CORE_ARGV_BUILTINS` — the argv builtins (`echo`).
- `GUEST_ARGV_BUILTINS` — `apt` and `apt-get`, taking words, which `boot_runtime` installs where a guest session is open.
- `BOUNDARY_BUILTINS` — `from-json`, `from-jsonl`, `from-json-at`, `from-csv`, `env`; each admits its result against the call's `Site` through `Site::admitted` ([[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[invariants/only-a-boundary-decides-a-type|only-a-boundary-decides-a-type]]).
- `CORE_SETS` — `[CORE_BUILTINS, BOUNDARY_BUILTINS, CORE_ARGV_BUILTINS]`, listed by every `Builtins` before its own sets.
- Host-installed rows outside `CORE_SETS`: `WATCH_BUILTIN` ([[invariants/a-host-lacks-what-it-cannot-run|a-host-lacks-what-it-cannot-run]]), `DETACH_BUILTIN` (Unix), `SURFACE_BUILTIN` (exarch installs the same body as `exarch-surface`).
- The control operators are machine forms, not rows ([[design/control-operators|control-operators]]).

## Bodies (`shell/builtins/`)

- `ambient.rs` — `cwd`, `args`, `user`, `home`, `nproc`, `env` ([[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]]).
- `codecs.rs` — the `from-*` and `to-*` codecs, in-memory `bytes-to-string`, and `echo`, whose arguments the machine has already judged (`check_base_argv`, [[map/core/exec|exec]]; [[design/codecs|codecs]]).
- `collections.rs` — `nth`, `length`, `range`, `elem`, `sort-indices` and `fold-lines`, the sole core builtin that applies a function. The list combinators are in the [[map/core/prelude|prelude]].
- `predicates.rs` (`keys`, `has`), `strings.rs` (string, regex and coercion), `math.rs` (`round`, `floor`); equality and order are `Value::equals` and `Value::compare`.
- `fs.rs` — the path predicates, `list-dir`, `file-info`, `glob`, `glob-all`, `resolve-path`, `absolute-path`, `abbreviate-home`, `temp-dir`, `temp-file`; `with-temp-*` are the prelude's ([[map/core/prelude|prelude]]).
- `shell.rs` — `cd`. `misc.rs` — `clear`, `reset`, `fail`, `raise`, `exit`, `warn`, `ask`, `builtin_surface` ([[decisions/261105_the-error-record|the-error-record]]).
- `concurrency.rs` — the rows `watch`, `detach`, `await`, `poll`, `is-done`, `first-settled`, `race`, `cancel`, `workers`: each decodes its arguments, calls the verb in `shell::concurrency` and shapes the value (`WorkerRow::ral_record` wrapped via `Value::from`). `spawn` is the machine's ([[map/core/shell-state|shell-state]]).
- `help.rs` — `help` and `explain`; `LANGUAGE_DOCS` holds a line for each control form, and a page for `grant` and `within`, to which exarch's prompt sends its agents; it is checked against the parser's keyword tables.
- `print.rs` — `Printable` for `Value` (`type Child<'a> = &'a Self`) over the one printer, `data/print.rs`. The builtins re-export no printer: each reader owns its `PrintParams` (`ral/src/repl/exec.rs`, `exarch/src/shell_eval.rs`, `core/src/authority/grant/value.rs`).
- `util.rs` — argument, IO and conversion helpers; `read_lines` is the one line reader, `stdin_lines` its buffered stdin instance.

## Bundled tools (`uutils.rs`)

- `declare_coreutils!` (`cross` and `unix` lists, `COREUTILS_UNIX_ONLY_TOOLS`), `DIFFUTILS_TOOLS` (`cmp`, `diff`), `RIPGREP_TOOLS` (`rg`).
- `bundled_tools` and `bundleable_tools` iterate tool names for this build and for any build, respectively. `bundled_name` and `bundled` classify a head; `serve` is the `--ral-bundled-tool` entry, whose `invoke` dispatches over the three families.
- A bundled head is a `Program::Tool`, never a manifest row: it runs as a re-exec'd child ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]], [[invariants/ral-is-one-executable|ral-is-one-executable]]).
