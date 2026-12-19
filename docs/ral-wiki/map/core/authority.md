---
generated_at_commit: a31af0f9
generated_at_date: 2026-12-18
covers_paths: [core/src/authority.rs, core/src/authority/policy.rs, core/src/authority/policy/, core/src/authority/grant.rs, core/src/authority/grant/, core/src/authority/guard.rs, core/src/authority/guard/, core/src/authority/remedy.rs, core/src/shell/grant.rs, core/src/shell/grant/decode.rs, core/src/shell/load/profile.rs, core/src/own.rs, core/src/own/]
---

# Map: core / authority

**`authority/` resolves grants into stacked layers and judges requests in process: policy, grant, guard, and the grant parser in `shell/grant`; this page points at their files.** The OS projection of the same layers is [[map/core/sandbox|sandbox]]; the walk and handles they judge are [[map/core/path|path]].

## `core/src/authority/`

- `authority.rs` — module root; `Baseline::of_host` resolves the system reads and attaches the sandbox's boot-pinned images.
- `remedy.rs` — the one wording of each fix a guard refusal, kernel-denial hint or launch refusal ends in.

### `policy/` — the resolved model

- `lattice.rs` — `Grant<Resolved>` (one resolved layer: exec, fs, `Net`, `Gpu`, editor and shell verb sets), `GrantStack`, independent lexical chains of layers (`push`, `remove`, `rehold`, `permits(Flag)`, `chains`, `slice_from`; `Meet` sets stacks side by side as chains), `Evidence { positive, negative }`, `Fragment` (an extension, consumed only by `Grant<Resolved>::extend`), `Extent`, `GrantPath<R>` (a spelling and what its walk made of it), `Meet`, `Join`, `Axis`; `Grant<Resolved>::value` shows a layer as a `LayerValue`. `GrantStack`, `Grant<Resolved>`, `GrantPath`, `Extent`, `Table`, `FsLayer` and the exec rules implement `Datum`, a stack as its chains, validating paths without resolving them ([[map/core/transport|transport]]).
- `table.rs` — `Table<A, D>`: allowances and exclusions as two sets, with `Allows`, `Denies`, `Withheld`, `evidence`, `withheld` and the pointwise `meet`/`join` ([[design/authority-tables|authority-tables]]).
- `fs.rs` — the fs instance: `FsOp`, `FsAllow`, `FsDeny`, `FsLayer`, `FsRules`, `Baseline`, `region` (each chain's `chain_region`, met), `ReadRegion`; `GrantStack::{judge, locate, read, refusal_fs, admits_fs}` turn evidence into a `Verdict` that marks a handle; `Ungoverned` is the user's-own-authority mint.
- `exec.rs` — the exec instance: `Program`, `Subject`, `ExecAllow`, `ExecDeny`, `Veto`, `ExecRules` (a newtype over `Table<ExecAllow, ExecDeny>`); `GrantStack::{admit, admit_name}` and `Admitted` ([[invariants/nothing-launches-unjudged|nothing-launches-unjudged]]); `KernelRules` (`ExecRules::for_kernel`, `with_support`) is the table as the kernel holds it; `rules` is the exec meet of any run of layers.
- `deputy.rs` — `deputy_prefixes`: the prefixes a stack makes both exec-admitted and fs-writable; reports and never denies.
- `lattice_tests.rs` — the algebra's law tests (`law_N_*`).

### `guard/` — the in-process enforcer

- `enforce.rs` — free functions over the whole stack: `check_exec`, `check_exec_name`, `check_flag`, `check_device_name`, `fs_denial`; each returns a `Denial` (from `fact`), never a runtime value ([[decisions/260605_witness-collapse|witness-collapse]]).

### `grant/` — construction from authored values

- `value.rs` — the grant value as data: `Grant<S>` (`exec`, `fs`, `net`, `gpu`, `editor`, `shell`; `Written` by default, `Resolved` once frozen), `ExecTable`, `FsTable`, `Target` (`Name`, `File`, `Dir`, `Select`), `Grant::deny_all`, the `Datum` of each, and `LayerValue` ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).
- `freeze.rs` — the anchor and the walk of one place: `FreezeCtx`, `Place`, `Anchor`, `Selector` (`Path | Toolchain(Toolchain)`), `host_absolute`, `refuse_the_world`; the error-path steps `at`, `at_field`, `at_index`, `at_payload` ([[design/capability-freeze|capability-freeze]]).
- `paths.rs` — `Polar`: an allowance keeps a position, an exclusion the objects its walk held.
- `resolve.rs` — the one freeze, `Grant::freeze` and `Grant::fragment`: every place, target and selector walked into a `Grant<Resolved>`, with every refusal of a spelling; `Keyed` and `name_rules` make a walked exec target rules, including `PATH` lookup ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- `toolchains.rs` — `Toolchain`, `Location`, `LISTED`, `SYSTEM_READS`; `chosen`, `walked`, `expand_in`, `system_reads_in` ([[design/grant|grant]] §Selectors states the rules).
- `host.rs` — `Baseline::of_env` / `of_home`: the system reads as prefixes.

## `core/src/shell/`

- `grant.rs` — `Shell::freeze_ctx`, `Shell::freeze_grant` for a grant the host writes, and `Shell::freeze_grant_with_env` for one a receiving root freezes before it installs its env; re-exports `read_grant` and the spawn types.
- `grant/decode.rs` — `read_grant`, which words `Grant::decode`'s refusals in the grant vocabulary, and `decode_capability_map` (crate-private), which reads a capability value and freezes it ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- `load/profile.rs` — `load_capabilities_from_{str,path}`, `load_fragment_from_{str,path}`, `apply_session_profiles`: a `.ral` profile checked and run closed, returning `Result<_, LoadError>`, then decoded.
- `grant/spawn.rs` (`SpawnGrant`) is [[map/core/transport|transport]]'s; the shell adapter `Shell::{locate, judge, check, sandbox_projection}` is in `runtime/state/checks.rs`, mapped in [[map/core/shell-state|shell-state]].

## `core/src/own.rs`, `own/`

- `own.rs` — files a program touches on its own account, outside any grant: `OwnDir`, `UserFile`, `read_named`, `read_named_source`, `open_named`, `kind_named`, `create_named`; authority comes from `Ungoverned`, actions use `fact::OwnAct`, and `OwnError` wraps into `io::Error` via `IoCause` so `io` never depends on `own` ([[decisions/261022_own-files|own-files]]).
- `own/site.rs` — the two authority mints, `Silent::{Read, Write}`; no syscall sites.

## See also

[[design/grant|grant]], [[design/authority-tables|authority-tables]], [[design/capability-freeze|capability-freeze]], [[internals/exec-judgment|exec-judgment]], [[internals/capability-enforcement|capability-enforcement]], [[related/access-control-algebra|access-control-algebra]].
