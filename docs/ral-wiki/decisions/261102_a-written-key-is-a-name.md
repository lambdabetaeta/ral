---
status: active
amended_by: [decisions/261102_the-checked-ir-is-the-calculus]
verified_at_commit: e05b402a
verified_at_date: 2026-12-14
anchors: [IndexKey, Key, Prim::Index, nth, BOUNDARY_BUILTINS]
---

# A written key is a name

**How a key is written decides what it reads: a written name reads a record field, a whole number a list element, a computed string a map value; quotes never decide a type.**

## Context

- A read whose typing rule is a disjunction (record field, list element or map value) must be resolved from later uses, which costs principal types: it needs deferred obligations, shape defaults and index-made weak variables.
- Data arriving from outside has no record-or-map shape of its own; the script's use decides.

## Decision

- **One typing rule per read, unified at once.** `$r[host]`, `$r['user name']`, `$r["user name"]` and `$r[true]` require `[label: α | ρ]`; `$xs[0]` requires `[α]`; `$m[$k]`, `$m["k$i"]`, `$m[!{f}]` and `$m[$[…]]` require `Map α` with a `String` key. None defers, defaults a shape or marks a variable weak.
- **A computed list position uses `nth : ∀α. Int → [α] → F α`.** A written position is a whole number from zero; a negative or fractional numeral is a parse error with a hint to quote a numeric field name. A path or tilde word must be quoted to be a name; a tag keys nothing.
- **Literals and patterns share the alphabet.** Words and constant quoted strings name fields, so `[a: 1, "b c": 2, 'd': 3]` is a record; any computed key makes the literal a map. `[:]` is the empty map and `[:, a: 1]` a map on written keys. Patterns accept written keys only.
- **Options and contracts follow suit:** a constant `"dir":` names a `within` or `grant` option, and a quoted field is checked against the rc, manifest and profile tables like a bare one.
- **A boundary takes the type its script uses**, checked at the call: `!{env}[HOME]` checks a field, `keys !{env}` uses a map; `from-csv` rows are records under label reads and maps under computed ones, cells staying text. `to-csv` takes the columns and record or map rows, and refuses a non-scalar cell by row and key before writing. The boundary set is closed: `from-json`, `from-jsonl`, `from-json-at`, `from-csv`, `env`, and the host boundaries `exarch-agents`, `exarch-pins`, `exarch-transcript` and `_ed-state`.
- **Key form is represented, not rediscovered.** `IndexKey` in the AST and `Key` in the IR are `Label`, `Position` or `Data`; only `Data` holds an expression. The three reads are value-only `Prim::Index` operations ([[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]]). A failed read is an ordinary unification failure whose reason selects the help, including `nth` for a computed position ([[design/records-and-maps|records-and-maps]]).

## Rejected

- **An opaque `Json` type:** loses typed decoding before effects.
- **`$r.host`:** collides with interpolation such as `"$f.txt"`.
- **Quotes marking data:** makes `$x["HOME"]` differ from `$x[HOME]` for no use.
- **An `Idx` constraint for computed list positions:** keeps weak variables to serve a handful of call sites; `nth` states the operation.

## Consequences

- A record helper stays row-polymorphic and a map helper element-polymorphic, inline or named.
- `use` is not a boundary: a module path is linked at check time and its public schemes instantiate in the importer ([[decisions/260606_cacheless-module-loader|cacheless-module-loader]]).

## Where

- `IndexKey` (`core/src/syntax/ast.rs`); `Key` and `Prim::Index` (`core/src/ir.rs`).
- `nth` and `BOUNDARY_BUILTINS` (`core/src/shell/builtins.rs`); the host boundaries are registered by exarch (`exarch/src/shell_eval/builtins/harness.rs`) and ral's editor plugin (`ral/src/engine/ed_builtins.rs`).
- `docs/SPEC.md` §4.7–4.9, §9.4, §18.
