# A grant is decoded where it lands

**Authored policy crosses hosts as a grant value and recorded narrowings as opaque `SealedGrants`, both decoded and held only on the engine that enforces them.**

## Why

A position or object identity resolved on one host means nothing on another: a Windows OpenVMM host and its Linux guest disagree on what `/work` is and cannot share `RealPath`s or `ObjectId`s, so a ceiling's `cwd` or `scratch` and any recorded post-ceiling narrowings must be decoded and re-held only on the enforcing engine. A second freeze would be a second set of refusals ([[design/capability-freeze|capability-freeze]]), so a grant one route refuses could be spelled through another.

## Where

- `Grant::freeze` and `Grant::fragment` are the freeze (`core/src/authority/grant/resolve.rs`); `Grant::decode` reads a written grant, which judges shapes, keys and tags and walks nothing, and `read_grant` words its refusals in the grant vocabulary (`core/src/shell/grant/decode.rs`).
- A grant that arrives as data is read by `read_grant` and frozen against the receiving shell's anchor: `Shell::freeze_grant_with_env` and `Shell::freeze_grant` call `Grant::freeze` (`core/src/shell/grant.rs`). A spawn's `SpawnGrant::Restrict` holds the written grant, frozen in the child (`core/src/shell/grant/spawn.rs`).
- A host freezes the `Grant` it writes on its own machine: exarch's workspace layers and carve-outs (`exarch/src/policy.rs`) and synod's `host_stack` (`synod/src/grant.rs`). What it hands another host, a recipe's ceiling or `vm_ceiling`, is the written `Grant`, encoded by `Datum::encode` and returned as `Option<Grant<Resolved>>` from `EngineInstaller.recipe` (`core/src/engine.rs`).
- Narrowings above the launch ceiling leave an engine only through `Probe::GrantStack` (`core/src/engine/probe.rs`), which seals `Shell::recorded_grants()` into opaque `SealedGrants` (`core/src/protocol.rs`): the stack cut at `ceiling_len` by `GrantStack::slice_from`, whose chain continuing the ceiling's starts with the exec meet beneath the cut (`core/src/authority/policy/lattice.rs`, [[design/authority-tables|authority-tables]]). exarch keeps it unread in `Started.grants` (`AgentLog::grants`, `exarch/src/record.rs`) and hands it back in `Recipe.under`, which only `Engine::make` opens, re-holds and meets on the enforcing engine (`core/src/engine.rs`).
- A written grant is a `Grant` record whose `Datum` is its only codec (`core/src/authority/grant/value.rs`); tests write `Grant` too, as hosts do.
- Pinned by `a_ceiling_resolves_against_the_engines_own_anchor` (`exarch/src/boot.rs`), `only_narrowings_above_the_launch_ceiling_are_recorded` and `foreign_sealed_grants_refuse_the_attach` (`core/src/engine.rs`), `slice_from_preserves_birth_vs_rebirth_equivalence` (`core/src/authority/policy/fs.rs`), and `decode_inverts_encode` (`core/src/authority/grant/value.rs`).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[design/engine-protocol|engine-protocol]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].
