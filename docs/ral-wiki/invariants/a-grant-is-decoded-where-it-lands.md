# A grant is decoded where it lands

**Authored policy crosses hosts only as a grant value, parsed and frozen on the host that enforces it, and a host freezes the axes it writes for itself through the same one freeze.**

## Why

A position resolved on one host means nothing on another: a guest and its host disagree on what `/work` is, so a ceiling's `cwd` or `scratch` must name the enforcing engine's directory. A second freeze would be a second set of refusals ([[design/capability-freeze|capability-freeze]]), so a grant one route refuses could be spelled through another. Every refusal of a spelling is the freeze's, so it holds for every author.

## Where

- `Axes::freeze` and `Axes::fragment` are the one freeze (`core/src/authority/grant/resolve.rs`); `parse` is the one parser, which judges shapes, keys and tags and walks nothing (`core/src/shell/grant/decode.rs`, `pub(crate)`).
- `decode_grant` and `decode_fragment`, a parse then a freeze, are the only public entries for a grant value (`core/src/shell/grant/decode.rs`). Against the receiving shell's anchor, `Shell::decode_grant` and `Shell::decode_grant_with_env` call `decode_grant` and `Shell::freeze_grant` calls `Axes::freeze` (`core/src/shell/grant.rs`).
- A host freezes the `Axes` it writes on its own machine: exarch's workspace layers and carve-outs (`exarch/src/policy.rs`) and synod's `host_stack` (`synod/src/grant.rs`). What it hands another host, a root's ceiling or `vm_ceiling`, is the `GrantValue` its `Axes` encode.
- `GrantValue` is made only by encoding `Axes` (`core/src/authority/grant/value.rs`); the builders `Capabilities` and `ExecGrant` exist only under `cfg(any(test, feature = "test-util"))` (`core/src/authority/grant/builder.rs`).
- Pinned by `a_ceiling_resolves_against_the_engines_own_anchor` (`exarch/src/boot.rs`), and by `parse_inverts_the_encoder`, `a_typed_freeze_is_the_decoded_one` and `a_typed_refusal_is_the_decoded_one` (`core/src/authority/grant/value.rs`).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[design/engine-protocol|engine-protocol]].
