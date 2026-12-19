# An exclusion is located in one vocabulary

**Every consumer locates an exclusion by asking it (`Excluded::evidence` and `Excluded::positions` for the positions it holds, `followed` for where an access to its spelling lands), and no backend keeps its own copy.**

## Why

The enforcers must agree on where an exclusion is, or one held by one enforcer is open in another. The readings differ exactly on a link: the Unix renderers mask both its name and its target, while Windows carving never grants a link entry and needs the followed position alone. Each reading is a method on the type that knows the answer.

## Where

- `Excluded::evidence`, `Excluded::positions` and the `followed` methods (`core/src/path/handle/exclusion.rs`).
- `holds` and `positions` are read by `core/src/path/identity.rs`, `core/src/authority/sandbox/projection.rs`, `core/src/authority/sandbox/macos.rs` and `core/src/authority/sandbox/linux/landlock.rs`; `followed` by `core/src/authority/sandbox/carve.rs`, `core/src/authority/sandbox/windows/session.rs`, `core/src/authority/grant/resolve.rs` and `core/src/authority/grant/paths.rs`.
- Structural: no test pins it; these methods are the only API exposing an exclusion's positions.

## See also

[[invariants/grants-judge-objects|grants-judge-objects]], [[internals/holding-a-deny|holding-a-deny]].
