---
status: active
verified_at_commit: 3a2345d70025a730cf128e0f8c1b2e7d59d4109d
verified_at_date: 2026-12-23
anchors: [Generator::case, Generator::join_target, parse_case, parse_case_arm, fmt_case_exhaustiveness, CaseArm, step_case]
---

# `case` is syntax; `try` is not

**The set of a `case`'s arms is syntax, so every alternative is visible to the checker and exhaustiveness is always static; `try` keeps a first-class handler.**

## Context

- `case` eliminated a value: a tag-keyed record of thunks. The checker must place a `Capture` coercion inside each arm at a byte-side join, and can do so only for an arm it sees.
- An arm held in a variable, a non-literal table (`case $x $t`), or a spread inside a literal table was invisible. The witness typechecked and printed to the terminal while its capture returned nothing:

  ```ral
  let t = [ `some: { |p| echo b }, `none: { |p| echo z } ]
  let q = case `some () $t
  ```

- The same opacity defeated coverage: exhaustiveness was checked only for literal tables, so a computed one could miss a tag at run time.

## Decision

- **The set of alternatives is syntax; each alternative's body is an ordinary computation, however spelled.**
- The arms are written out at the `case`. A computed table, a `...` spread, a repeated tag, an empty arm list, a missing binder and a two-parameter arm are parse errors, refused before any payload is in flight.
- **A last arm `_:` takes every tag no arm above it names.** It is written too, so coverage stays static: the arms' labels close the scrutinee's row without it, and extend an open one with it. It receives the variant as it came, at the scrutinee's type. So a program that wants one tag of seven names one, and passes the rest on; an arm for a tag that is never made is refused as before.
- An arm's body is any atom: `` `ok: $handler `` and `` `ok: { |p| $handler $p } `` agree on type, route and coercion by construction, so a join is still decided by the arms' types, never by how an arm is written ([[design/types|types]]).
- At run time an arm is an `if`-like branch, not a lambda application: the payload is pushed as an argument and the body is forced in the `case`'s tail position, so status, context mutation and tail calls behave as in `if`.

**Why `try` differs.** `case` must prove a finite set of alternatives exhaustive, and an opaque table removes the label set the scrutinee's row is closed against, so the judgment cannot be stated. `try` has exactly two outcomes, fixed by the form; only the failure branch's implementation is opaque, and a reusable recovery function is a natural first-class value whose route its type states. This is the split between syntactic match clauses and the first-class function passed to `map`.

## Rejected

- **Giving `_:` the row of the remaining tags.** It is sound, and finer: what the arm receives could be matched without the named tags. But a function that changes `` `ok `` and passes the rest on would need a result row with `` `ok `` twice, which no closed variant has, so the arm's commonest use would be refused; and no term would any longer be free of duplicate labels ([[design/row-types|row-types]]).
- **Composable elimination tables** (assembled from pieces, extended by spread, chosen by configuration), permanently. Such a table is a totality claim with no proof: exhaustiveness would be checked against whatever pieces happened to be present, which under open rows ([[design/row-types|row-types]]) is a fact about a value's history, not the program. A nearly total table fails at run time on the one input nobody covered.
- **Making `try`'s handler syntax:** removes a useful abstraction and repairs no invariant.

## Where

- `Generator::case` and `Generator::join_target` (`core/src/typecheck/generate/control.rs`) unify the scrutinee's row with the arms' labels, over the empty row or, beside a `_:`, over a fresh one; `fmt_case_exhaustiveness` (`core/src/typecheck/explain.rs`) restates a row mismatch as missing or extra arms. An open scrutinee row still absorbs a label: principal row inference, kept on purpose.
- `CompKind::Case { scrutinee, arms, rest }` with `CaseArm { tag, body }` (`core/src/ir.rs`, [[map/core/ir|ir]]); a body and `rest` are computations.
- `parse_case`, `parse_case_arm` and `parse_rest_arm` (`core/src/syntax/parser.rs`) carry the refusals.
- `step_case` (`core/src/shell/evaluator/machine.rs`) selects the arm by label, and on a miss applies `rest` to the variant.
- `docs/SPEC.md` §8.3 (form), §17.1 (grammar), §17.6 (typing rule).
