---
status: active
amended_by: [decisions/261102_a-written-key-is-a-name, decisions/261225_a-bare-word-is-text]
verified_at_commit: f3451e433
verified_at_date: 2026-12-25
anchors: [Kind, Unifier::admit, meet_kind, KindMismatch]
---

# Operators are kinded

**A type variable carries a kind on the chain `number ⊂ numeric ⊂ scalar ⊂ nonunit ⊂ data ⊂ any`, and each operator states the kind it takes; there are no dictionaries.**

## Context

- `+`, `<`, `==` and interpolation accept several types, and a helper such as `let log = { |n| echo "n: $n" }` must stay generic.
- Without a stated requirement, `$["a" + "b"]` and `$[$f == $f]` are accepted and fail at run time.
- The set of predicates is closed and fixed, as Elm's `number` and SML's equality types are: nothing needs dictionaries passed at run time or instances resolved.

## Decision

- **Five kinds, ordered by the heads they admit.** Each head has a least kind and a kind admits every head at or below it:

  | kind | admits | demanded by |
  |---|---|---|
  | `number` | Int, Float | `+ - * /`, unary `-`, `< > <= >=` (hence the prelude's `lt`, `gt`, `sort-list`), `sort-list-by`'s key |
  | `numeric` | the above, and a String that spells a number | `int`, `float`, a status (`exit`, `fail`, `raise`, `exits`, `tolerate`) |
  | `scalar` | the above and Bool | each interpolation part |
  | `nonunit` (deep) | the above, bytes, lists, maps, records and tags | a boundary's result ([[invariants/no-use-takes-decoded-data-as-unit|no-use-takes-decoded-data-as-unit]]) |
  | `data` (deep) | everything but a block and a handle | `==`, `!=`, `str`, the encoders, host builtins that serialise their argument |
  | `any` | every head | what nothing constrains |

  **Text has no order**: it is sorted by `sort-text`, as a map sorts its keys. **Only what ends a run reads text**, `exit 1` and `[status: 2]`, by the one reading `int` has; what comes back is an `Int`.
  `%` is `Int → Int → Int`. `Unit` is in no kind below `data`, so it is neither a word nor an interpolant.
- **Two variables unite at the smaller kind.** Because the kinds form a chain, the meet is the lesser, and no meet binds a variable to a head.
- **Binding checks the head.** `nonunit` and `data` are deep: each imposes `data` on every component of a list, map, record or variant, and on the tail row's deep bit, so each field added later through the tail is data too.
- **A kind remembers where it was imposed.** The span that last narrowed a free variable's kind rides on its root, and a refusal draws a second caret there: *used as a number here*.
- **A scheme carries its kinds,** on the free nodes of its graph, so a stored name refuses in the next unit what it refused in its own.
- **One error code, `T0074` (`KindMismatch`),** serves a head the kind does not admit. The headline is the kind's; the guidance is the operator's: *to join text, interpolate*; *sort with `sort-list-by` and a key*.

## Rejected

- **SML '97 overloading resolved by defaulting,** which makes every helper monomorphic.
- **No overloading,** which needs a function per type.
- **Type classes with dictionaries,** a second resolution mechanism for a closed set of predicates.

## Where

- `core/src/ty/kind.rs`: `Kind`, `Kind::admits`, `Kind::is_deep`.
- `core/src/typecheck/unify.rs`: `Unifier::admit`, `meet_kind`, `fresh_kinded`.
- `core/src/typecheck/generate/data.rs`: the operand kind of each primitive; `core/src/typecheck/builtins.rs`: builtin schemes.
- `core/src/typecheck/explain.rs`: the `KindMismatch` report and its operator guidance.

See [[design/types|types]].
