# A grant is decoded where it lands

**Authored policy crosses hosts only as a grant value, and only the one decoder resolves it, on the host that enforces it.**

## Why

A position resolved on one host means nothing on another: a guest and its host disagree on what `/work` is, so a ceiling's `cwd` or `scratch` must name the enforcing engine's directory. A second front-end would be a second set of refusals ([[design/capability-freeze|capability-freeze]]), so a grant one route refuses could be spelled through another.

## Where

- `decode_grant` and `decode_fragment` are the only public entries (`core/src/shell/grant/decode.rs`); `Shell::decode_grant` and `Shell::decode_grant_with_env` call `decode_grant` against the receiving shell's anchor (`core/src/shell/grant.rs`); `decode_capability_map` is `pub(crate)`.
- `GrantValue` is made only by encoding `Axes` (`core/src/authority/grant/value.rs`); the builders `Capabilities` and `ExecGrant` exist only under `cfg(any(test, feature = "test-util"))` (`core/src/authority/grant/builder.rs`).
- Pinned by `a_ceiling_resolves_against_the_engines_own_anchor` (`exarch/src/boot.rs`).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[design/engine-protocol|engine-protocol]].
