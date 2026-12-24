# Marshalled IR is admitted before it runs

**Decoded IR is `Unadmitted`, and leaves it only by a check of every part; the evaluator never sees a term that was not checked.**

`Marshalled` bytes decode structurally into terms and schemes that are what the evaluator reads, but `Unadmitted<T>` keeps them private. `admit` walks one in place over `ir::Part` and checks what the types cannot say: each scheme's and site's graph, the ascending distinct keys of a record or map, the distinct keys of an update, the index into a recursive group, the names of a definition against its schemes, the options of a `within`, and the nesting of values. So a malformed parent is a typed refusal at its JSON path and never a panic or a wrong answer in the evaluator. The baked prelude is admitted by the same call.

## Why

- A parent's image crosses a trust boundary: the guest's engine and the host's relay are different processes, and the structural decoder admits no semantic validity of its own.
- An unchecked term has a type of its own, so it cannot be handed to the machine by mistake; the only way out is `admit`. Serde itself checks nothing here, so a term, a scheme or a site is decoded only inside an `Unadmitted`.
- `Part::each` names every field of every form, so a new form does not compile until admission can reach it.

## Where

- `Unadmitted::admit` (`core/src/marshal/read/ir.rs`), over `Part::each` (`core/src/ir.rs`).
- `BakedPrelude` (`core/src/shell/boot.rs`).
- The one reader is `marshal::read`, called by `Shell::child_of` for both carriers (`core/src/marshal.rs`, `core/src/shell/runtime/state/construct.rs`).
- Pinned in `core/src/marshal/tests/ir.rs`, for example `a_malformed_scheme_is_refused_wherever_a_parent_carries_one`.

## See also

[[design/engine-protocol|engine-protocol]], [[map/core/transport|transport]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]].
