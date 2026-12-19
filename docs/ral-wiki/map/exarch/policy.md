---
generated_at_commit: 21dcee55
generated_at_date: 2026-12-17
covers_paths: [exarch/src/policy.rs, exarch/src/policy/, exarch/PROFILES.md, exarch/data/dangerous.exarch.ral, exarch/data/reasonable.exarch.ral, exarch/data/edit-only.exarch.ral, exarch/data/read-only.exarch.ral, exarch/data/minimal.exarch.ral, exarch/data/confined.exarch.ral]
---

# Map: exarch / policy

**exarch's sandbox is ral's [[design/grant|grant]]: `policy.rs` composes ceiling, restricts, deny and self layers into one frozen `GrantStack`, and `policy/base.rs` holds the bases.** The stack's per-check fold is the one meet that ever runs ([[map/core/authority|authority]], [[decisions/261021_one-path|one-path]]).

```text
  ceiling = base ◁ extension?
  stack   = [ceiling, restrict₁, …, restrictₙ, deny(restricts)?, deny(credentials)?, self?]
```

## Composition: `policy.rs`

- `for_invocation(cwd, scratch, base_name, extension, restrict_files, own)` freezes against the cwd and scratch, reads `provider::credential_files()` and returns `Invocation { stack, restricts }`. `lib.rs::run` passes `sandbox::pinned_arg0()` as `own`.
- `for_workspace(base, folders, scratch)` is exarch-gui's host stack and cwd. Below `dangerous` it extends the ceiling over the shared folders and pushes a shell layer admitting only `ShellVerb::Chdir`, each frozen from typed `Grant`, so no child outlives a folder's withdrawal through `detach`; `secure_host_stack` adds the carve-outs below.
- **Ceiling.** `resolve_base` loads the named base; an `--extend` file loads as a `Fragment` and `Grant<Resolved>::extend` adds it, still one layer ([[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]]).
- **Restricts.** Each `--restrict` file is pushed as its own layer.
- **Deny layers**, only when `!stack.fs_is_top()`: one over the restrict files' paths (if any), one over every product's credential files. They are separate layers so no profile can omit them and no `--extend` can widen them; the `--extend` file is not denied.
- **Self layer**, only when `!stack.exec_is_top()`: `self_layer` excludes the binary `own` names from exec. `own: None` refuses as `PolicyFailure::OwnBinaryUnpinned`.
- `dangerous` with no restrict adds no layer, so no launch needs an OS sandbox.
- `deny_layer` and `self_layer` build typed `Grant`; `carve_out` freezes them with `Grant::fragment` and extends the top by the fragment ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). A path `host_absolute` refuses fails the layer whole.
- What these layers guarantee is [[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]].

## Loading and bases: `policy/`

- `load.rs` runs `ral_core::shell::load::profile::load_capabilities_from_*` (`load_fragment_from_*` for `--extend`) under the flag that named the file, preserving full `LoadError::plain()` compiler diagnostics on failure; an `exit` or stop inside a profile becomes `crate::failure::PolicyFailure::EscapedLoad`. `absolute_in` anchors a command-line path at the cwd.
- `base.rs` embeds the six bases (`include_str!` of `exarch/data/*.exarch.ral`); `Base` lists them loosest first. `parse_base` is the one parser of a base's name and `PolicyFailure::UnknownBase` offers every base. `base_value` evaluates a base to its `FOValue` in a shell at the filesystem root; it is the guest ceiling under `--vm` and in exarch-gui.
- What each base grants is stated in `exarch/PROFILES.md` and in `exarch/data/{dangerous,reasonable,edit-only,read-only,minimal,confined}.exarch.ral`; `exarch/examples/git.exarch.ral` is the canonical `--extend`.
- `policy/golden/default-boot-grant.md` pins the boot grant the prompt prints ([[map/exarch|exarch]], [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).

## Spawned children

- `base_layer(base_name, ctx)` is exarch's `GrantNarrower`, installed as the engine installer's `narrow`; it resolves a base against the child's cwd and scratch.
- A spawn's grant is one layer ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]]): `SpawnGrant::layer` (`core/src/shell/grant/spawn.rs`) maps `Inherit` to the top, `Base(name)` to the narrower and `Restrict(grant)` to `Grant::freeze`.
- `enquiry.rs::Grant::decode` admits `` `inherit ``, the names `spawn_bases` yields (`Base::spawnable` excludes `dangerous` and `minimal`) and `` `restrict R `` with `R` a map.
- `child_engine` (`agent/desk/agents.rs`) hands the marshalled parent to the child's transport; core's `Shell::child_of` pushes the layer with `SpawnGrant::narrow_onto` ([[map/core/transport|transport]]).
- A spawn only narrows ([[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]). A spawn's `R` gets no self layer, since it names no file.
