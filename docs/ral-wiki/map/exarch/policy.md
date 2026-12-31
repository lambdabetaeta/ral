---
generated_at_commit: 15bf21b56
generated_at_date: 2026-12-30
covers_paths: [exarch/src/policy.rs, exarch/src/policy/, exarch/PROFILES.md, exarch/data/dangerous.exarch.ral, exarch/data/reasonable.exarch.ral, exarch/data/edit-only.exarch.ral, exarch/data/read-only.exarch.ral, exarch/data/minimal.exarch.ral, exarch/data/confined.exarch.ral]
---

# Map: exarch / policy

**exarch's sandbox is ral's [[design/grant|grant]]: `policy.rs` composes ceiling, restricts, deny and self layers into a `GrantStack`, and `policy/profile.rs` declares the built-in profiles.**

```text
  default = reasonable ◁ config* ◁ extension?
  ceiling = {default, base ◁ extension?}     (dangerous: {dangerous ◁ extension?})
  stack   = [ceiling, {restrict₁, …, restrictₙ}, deny(files)?, deny(credentials)?, self?]
```

## Composition: `policy.rs`

- `Sandbox { cwd, base, extend, restrict }` is what was typed of an exarchate's sandbox, each file by value (`CapabilityFile`, with the paths that it `use`s); the log keeps it ([[internals/resume|resume]]). What the config files grant is kept in `AccountStore::stated` alone. `for_invocation(scratch, sandbox, config, own)` resolves the grants of both, at a launch and at a resume alike, against the cwd and scratch, the cwd said to be written by earlier exarchates ([[design/capability-freeze|capability-freeze]]), reads `provider::credential_places()` and returns the stack. `launch.rs` passes `sandbox::pinned_arg0()` as `own`.
- `for_workspace(profile, folders, scratch, config)` is exarch-gui's host stack and cwd. Below `dangerous` it extends each peer of the ceiling over the shared folders and pushes a shell layer admitting only `ShellVerb::Chdir`, each resolved from typed `Grant`; `config` is the global file and what was approved of each folder (`folders::config_over`, `SharedFolder::approved`), which `CapabilityFile::moored` holds to that folder. `policy/machine.rs`: `machine_ceiling` takes over the denials that a machine can hold, and `folders::holds_in_a_machine` refuses the others. So no child outlives a folder's withdrawal through `detach`; `secure_host_stack` adds the carve-outs below.
- **Ceiling.** `ceiling` gives a `Ceiling`, one or two bases each with what extends it, and `peers` resolves each through `Grant::resolve_extended` ([[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]]); it crosses to a place in `FreshSession.host_config`. `offline` asks the network's fate without resolving paths, and `machine_ceiling` is a machine's: the base, and the files' denials but those of files.
- **Restricts.** The `--restrict` files are pushed as peers (`GrantStack::push_peers`), so their order says nothing ([[design/authority-tables|authority-tables]]).
- **Deny layers**, only when `!stack.fs_is_top()`: one over the `--extend` and `--restrict` files and what they `use` (if any), one over every product's folders of credentials, of sockets and of machines, and over its state folder, and exarch's config folder and file, for writing. They are separate layers so no profile can omit them and no `--extend` can widen them.
- **Self layer**, only when `!stack.exec_is_top()`: `self_layer` excludes the binary `own` names from exec. `own: None` refuses as `PolicyFailure::OwnBinaryUnpinned`.
- Without a restrict or extension, `dangerous` pushes a neutral ceiling and imposes no confinement.
- `deny_layer` and `self_layer` build a typed `Grant` that only denies, and resolve it ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). A path `host_absolute` refuses fails the layer whole.
- What these layers guarantee is [[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]].
- **One maker of a resolver**, `without_session(folder)`: what a config file's words mean outside a session, its `scratch` a folder beside those of all exarchates. `resolver` lays the session's scratch and the folders that an agent may have written over it.

## Loading and profiles: `policy/`

- `load.rs`: `CapabilityFile::all` runs `ral_core::shell::load::profile::load_capabilities_from_path` on each file, in a shell of its own (`library::reader`: the prelude, and nothing printed) that ends with the start's stop, and under the flag that named the file, preserving full `LoadError::plain()` compiler diagnostics on failure; an `exit` or stop inside a profile becomes `crate::failure::PolicyFailure::EscapedLoad`.
- `profile.rs` embeds the six profiles (`include_str!` of `exarch/data/*.exarch.ral`); `Profile` lists them, roughly from the loosest. `parse_profile` reports `PolicyFailure::UnknownProfile` for an unknown name. `profile_grant`, from which every exarchate starts, evaluates a profile to a `Grant` in such a shell at the filesystem root, adds `env: []` to all but `dangerous`, and is the guest ceiling under `--vm` and in exarch-gui.
- What each profile grants is stated in `exarch/PROFILES.md` and in `exarch/data/{dangerous,reasonable,edit-only,read-only,minimal,confined}.exarch.ral`; `exarch/examples/git.exarch.ral` is the canonical `--extend`.
- `policy/golden/default-boot-grant.md` pins the boot grant the prompt prints ([[map/exarch|exarch]], [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).

## Spawned children

- `named_profile(name)` is the grant of a built-in profile, silent on `env`; the `EngineDefinition` has it, and core resolves it ([[design/capability-freeze|capability-freeze]]).
- A spawn's grant is one layer: `SpawnGrant::resolve` (`core/src/shell/grant/spawn.rs`) maps `Inherit` to the neutral layer, `Profile(name)` to its grant resolved over the machine's variables, and `Restrict(grant)` to `Grant::resolve`.
- `enquiry.rs::Grant::decode` admits `` `inherit ``, the names `spawn_profiles` yields (`Profile::spawnable` excludes `dangerous` and `minimal`) and `` `restrict R `` with `R` a map.
- `agent/enquiry/agents.rs` makes the child engine at the parent's location with `Origin::Child`; core's `Shell::child_of` pushes the layer with `SpawnGrant::push_onto` ([[map/core/transport|transport]]).
- A spawn only narrows ([[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]). A spawn's `R` gets no self layer, since it names no file.
