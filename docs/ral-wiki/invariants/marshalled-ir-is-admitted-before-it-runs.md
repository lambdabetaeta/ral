# Marshalled IR is admitted before it runs

**A child receives its parent's IR only through admission that rebuilds every node through its constructor; the evaluator never sees raw IR.**

`Marshalled` bytes decode structurally into IR over `RawData`, whose leaves (schemes, sites, record fields, byte strings) are the unchecked wire forms. Admission walks that tree and rebuilds it over `RuntimeData`, passing each scheme through `Scheme::new`, each site through `Site::new`, and each record and map node through a sorted-and-distinct check, so a malformed parent is a typed refusal at its JSON path and never a panic or a wrong answer in the evaluator.

## Why

- A parent's image crosses a trust boundary: the guest's engine and the host's relay are different processes, and the structural decoder admits no semantic validity of its own.
- The two representations are different types, so a raw node cannot be handed to the machine by mistake; the only way across is the admitting function.

## Where

- `admit_val`, `admit_comp`, `admit_module` (`core/src/marshal/read/ir.rs`) call `Scheme::new` and `Site::new`; `IrData` is implemented by `RawData` (`core/src/marshal/wire.rs`) and `RuntimeData` (`core/src/ir.rs`).
- The one reader is `marshal::read`, called by `Shell::child_of` for both carriers (`core/src/marshal.rs`, `core/src/shell/runtime/state/construct.rs`).
- Pinned in `core/src/marshal/tests/ir.rs`, for example `malformed_schemes_in_linked_and_recursively_linked_modules_are_typed_refusals`.

## See also

[[design/engine-protocol|engine-protocol]], [[map/core/transport|transport]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]].
