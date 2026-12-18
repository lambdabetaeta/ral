# A grant is decoded where it lands

**Authored policy crosses hosts as a grant value and recorded narrowings as opaque `SealedGrants`, both decoded and held only on the engine that enforces them.**

## Why

A position or object identity resolved on one host means nothing on another: a Windows OpenVMM host and its Linux guest disagree on what `/work` is and cannot share `RealPath`s or `ObjectId`s, so a ceiling's `cwd` or `scratch` and any recorded post-ceiling narrowings must be decoded and re-held only on the enforcing engine. A second freeze would be a second set of refusals ([[design/capability-freeze|capability-freeze]]), so a grant one route refuses could be spelled through another.

## Where

- `Axes::freeze` and `Axes::fragment` are the one freeze (`core/src/authority/grant/resolve.rs`); `parse` is the one parser, which judges shapes, keys and tags and walks nothing (`core/src/shell/grant/decode.rs`, `pub(crate)`).
- `decode_grant` and `decode_fragment`, a parse then a freeze, are the only public entries for a grant value (`core/src/shell/grant/decode.rs`). Against the receiving shell's anchor, `Shell::decode_grant_with_env` calls `decode_grant` and `Shell::freeze_grant` calls `Axes::freeze` (`core/src/shell/grant.rs`).
- A host freezes the `Axes` it writes on its own machine: exarch's workspace layers and carve-outs (`exarch/src/policy.rs`) and synod's `host_stack` (`synod/src/grant.rs`). What it hands another host, a recipe's ceiling or `vm_ceiling`, is the `GrantValue` its `Axes` encode, returned as `Option<GrantLayer>` from `EngineInstaller.recipe` (`core/src/engine.rs`).
- Narrowings above the launch ceiling leave an engine only through `Probe::GrantStack` (`core/src/engine/probe.rs`), which seals `Shell::recorded_grants()` into opaque `SealedGrants` (`core/src/protocol.rs`): the stack cut at `ceiling_len` by `GrantStack::slice_from`, whose chain continuing the ceiling's starts with the exec meet beneath the cut (`core/src/authority/policy/lattice.rs`, [[design/authority-tables|authority-tables]]). exarch keeps it unread in `Started.grants` (`AgentLog::grants`, `exarch/src/record.rs`) and hands it back in `Recipe.under`, which only `Engine::make` opens, re-holds and meets on the enforcing engine (`core/src/engine.rs`).
- `GrantValue` is made only by encoding `Axes` (`core/src/authority/grant/value.rs`); the builders `Capabilities` and `ExecGrant` exist only under `cfg(any(test, feature = "test-util"))` (`core/src/authority/grant/builder.rs`).
- Pinned by `a_ceiling_resolves_against_the_engines_own_anchor` (`exarch/src/boot.rs`), `only_narrowings_above_the_launch_ceiling_are_recorded` and `foreign_sealed_grants_refuse_the_attach` (`core/src/engine.rs`), `slice_from_preserves_birth_vs_rebirth_equivalence` (`core/src/authority/policy/fs.rs`), and `parse_inverts_the_encoder`, `a_typed_freeze_is_the_decoded_one` and `a_typed_refusal_is_the_decoded_one` (`core/src/authority/grant/value.rs`).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[design/engine-protocol|engine-protocol]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].
