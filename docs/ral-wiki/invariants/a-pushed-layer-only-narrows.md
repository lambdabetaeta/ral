# A pushed layer only narrows

**Pushing a layer onto a grant stack permits nothing the stack did not already permit, for running, reading and writing alike, a spawn's layer included.**

## Why

Delegation and nesting are safe only if authority is monotone: a `grant` block or a child agent holds at most its parent's authority. A stack's authority is the meet of its layers, extension happens before a layer is pushed, and a layer leaves only when the block that pushed it ends, so non-escalation is structural and needs no comparison with the parent. A spawn that names a base looser than its parent gains nothing.

## Where

- `GrantStack::push` is the one way to add a layer, and the stack's field is `pub(super)` to `authority::policy` (`core/src/authority/policy/lattice.rs`); `SpawnGrant::push_onto` pushes a spawn's layer (`core/src/shell/grant/spawn.rs`).
- Pinned by `law_10_restriction_attenuates` (`core/src/authority/policy/lattice_tests.rs`) and `a_looser_profile_cannot_widen_a_restricted_parent` (`exarch/src/policy.rs`).

## See also

[[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]].
