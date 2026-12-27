---
generated_at_commit: 46a3fa2af
generated_at_date: 2026-12-27
covers_paths: [core/src/shell/prelude.ral]
---

# Map: core / prelude

**`core/src/shell/prelude.ral` is the standard library in ral, baked at build time and seated once into the runtime's Σ, shared by its shells.** Its exports are the top-level `let`s of the file and `docs/SPEC.md` §15; the `##` line above each is its `help` and `explain` text.

- `core/build.rs` scans the file once into `PRELUDE_DOCS` (what `help` prints, [[map/core/builtins|builtins]]); only values and schemes survive the bake, so the docs cannot be recovered from the blob. A source sees the prelude's names because its caller passes them to `elaborate` among the session's bindings ([[map/core/elaboration|elaboration]]).
- `shell::boot::bake_prelude` returns the type-checked, annotated IR (`typecheck::bake_prelude` over core's own manifest, [[map/core/typecheck|typecheck]]), vets that every phrase is a `Define` of a value, and serialises it as a `postcard` blob; each host's build script writes it and `baked_prelude!` embeds it as a `BakedPrelude`.
- `BakedPrelude::seat` evaluates the blob once, on a core-only shell, and installs the resulting map as the runtime's prelude tier; every shell of that runtime shares it. A prelude that fails to run panics rather than seat a partial one.
- **Bake hazard.** `postcard` carries no schema, so a field added to `CompKind`, `Val`, `Pattern` or the scheme vocabulary would silently invalidate an old blob. The guard is that `ral-core` is a build-dependency of every host: any change to it reruns the host's build script and bakes afresh. A file the script reads without core compiling it needs its own rerun line.
- The list combinators are `each` and `fold` (tail recursion), `map` and `filter` (over `fold`), `sort-list` and `sort-list-by` (over `map`, `sort-indices` and `nth`), `sort-text-by` (over `group-by`) and `sort-text` (over `sort-text-by`). `map-lines`, `filter-lines` and `each-line` run over `fold-lines` ([[design/builtins|builtins]], [[design/capture|callback grades]]).
- Other families: derived list and string operations (`take`, `drop`, `last` over `length` and `nth`, `for`, `reduce`, `zip`, `words`), recovery helpers (`attempt`, `tolerate` and `passes` over `exits`, and tail-recursive `retry`, which forces its body directly on `$n <= 1` without `try` so the final failure keeps its typed `Reason` and live span), `audit` report readers (`commands`, `succeeded`), and fan-out over `gather` and `spawn` (`par`, `both`, `first-success`; [[decisions/261020_gather|gather]]). Each is an ordinary function of fixed arity ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- `with-temp-dir` and `with-temp-file` are `guard` over `temp-dir` / `temp-file`: the body receives the path, the path is removed when the body's extent ends, and the body's value and grade are preserved ([[decisions/261111_a-guard-acquires|a-guard-acquires]]).
- `if`, `case` and `try` are not prelude bindings: they are IR forms ([[map/core/ir|ir]]), and `try` is one of the nine control operators ([[design/control-operators|control operators]]).
