---
generated_at_commit: a20913dfd
generated_at_date: 2026-12-30
covers_paths: [core/src/authority.rs, core/src/authority/policy.rs, core/src/authority/policy/, core/src/authority/grant.rs, core/src/authority/grant/, core/src/authority/guard.rs, core/src/authority/guard/, core/src/authority/remedy.rs, core/src/shell/grant.rs, core/src/shell/grant/decode.rs, core/src/shell/load/profile.rs, core/src/own.rs, core/src/own/]
---

# Map: core / authority

**`authority/` resolves grants into stacked layers and judges requests in process: policy, grant, guard, and the grant parser in `shell/grant`; this page points at their files.** The OS projection of the same layers is [[map/core/sandbox|sandbox]]; the walk and handles they judge are [[map/core/path|path]].

## `core/src/authority/`

- `authority.rs` — module root; `Baseline::of_host` resolves the system reads and attaches the sandbox's boot-pinned images.
- `remedy.rs` — the one wording of each fix a guard refusal, kernel-denial hint or launch refusal ends in.

### `policy/` — the resolved model

- `lattice.rs` — `Layer` (one resolved grant: `FsLayer`, `ExecRules` and `Privileges`, the table of `Privilege`, which are the network, the GPU, the host's variables, each or all, and each `Flag`: a verb, or one MCP server), `GrantStack`, independent lexical chains, each a list of `Peers`, the layers pushed at once (`push`, `push_peers`, `push_stack`, `remove`, `rehold`, `permits(Flag)`, `gives` for a variable, `chains`, `above`, `shuts_sockets`; `Meet` sets stacks side by side as chains), `Evidence { positive, negative }`, `Extension` (an extension, consumed only by `Layer::extend`), `Extent`, `GrantPath<R>` (a spelling and what its walk made of it), `Meet`, `Join`; `Layer::written` is a layer as a `Grant`. `GrantStack`, `Layer`, `GrantPath`, `Extent`, `Table`, `FsLayer` and the exec rules implement `Datum`, a stack as its chains of peers, validating paths without resolving them ([[map/core/transport|transport]]).
- `table.rs` — `Table<A, D>`: allowances and exclusions as two sets, with `Allows`, `Denies`, `Withheld`, `evidence`, `withheld` and the pointwise `meet`/`join` ([[design/authority-tables|authority-tables]]).
- `fs.rs` — the fs instance: `FsOp`, `FsAllow`, `FsLayer`, `FsRules` (exclusions are `GrantPath<Excluded>`), `Baseline`, `region` (each chain's `chain_region`, met), `ReadRegion`; `GrantStack::{judge, locate, read, refusal_fs, admits_fs}` turn evidence into a `Verdict` that marks a handle; `Ungoverned` is the user's-own-authority mint.
- `exec.rs` — the exec instance: `Program`, `Subject`, `ExecAllow`, `ExecDeny`, `Veto::refuses`, `ExecRules` (a newtype over `Table<ExecAllow, ExecDeny>`); `GrantStack::{admit, admit_name}` and `Admitted` ([[invariants/nothing-launches-unjudged|nothing-launches-unjudged]]); `KernelRules` (`ExecRules::for_kernel`, `with_support`) is the table as the kernel holds it; `rules` is the exec meet of any run of layers.
- `deputy.rs` — `deputy_prefixes`: the prefixes a stack makes both exec-admitted and fs-writable; reports and never denies. `refuse_led`: the paths of one resolved grant that were reached by way of what it lets be written ([[design/capability-freeze|capability-freeze]]).
- `lattice_tests.rs` — the algebra's law tests (`law_N_*`).

### `guard/` — the in-process enforcer

- `enforce.rs` — free functions over the whole stack: `check_exec`, `check_exec_name`, `check_flag`, `check_device_name`, `fs_denial`; each returns a `Denial` (from `fact`), never a runtime value.

### `grant/` — construction from authored values

- `value.rs` — the grant value as data: `Grant { allow, deny }`, each a `Side` (`read`, `write`, `run`, `net`, `gpu`, `editor`, `shell`, all optional), `Item` (`` `any `` or one entry), `Server` (`Mcp`), `Target` (`Name`, `Bundled`, `File`, `Dir`, `Select`), `Grant::filled`, and the `Datum` of each ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).
- `freeze.rs` — path resolution: `GrantResolver`, `WrittenPath { base, payload }`, `PathBase`, `Selector` (`Path | Toolchain(Toolchain)`), `host_absolute`, `refuse_the_world` ([[design/capability-freeze|capability-freeze]]).
- `paths.rs` — `Polar`: an allowance keeps a position, an exclusion the objects its walk held.
- `resolve.rs` — `Grant::{resolve, resolve_extension, resolve_extended}`, the last over a list of extensions, and `offline_extended`, one resolver over the parts of a grant; `Grant::moored` binds `cwd` and `gitdir` to another folder's; `Keyed` and `name_rules` resolve exec targets, including `PATH` lookup. `Error::at` adds `Projection::{Field, Index, Payload}` to locate a refusal in the grant ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- `toolchains.rs` — `Toolchain`, `Location`, `LISTED`, `SYSTEM_READS`, `LIBRARIES`; `chosen`, `walked`, `expand_in`, `system_reads_in` ([[design/grant|grant]] §Selectors states the rules).
- `host.rs` — `Baseline::of_env` / `of_home`: the system reads as prefixes.

## `core/src/shell/`

- `grant.rs` — `Shell::{grant_resolver, resolve_grant}`; re-exports `read_grant`, `SpawnGrant` and `NamedProfile`.
- `grant/decode.rs` — `read_grant` decodes a written grant and names the axis of a refusal; the vocabulary's words are the checker's; `decode_capability_map` reads and resolves a capability value ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- `load/profile.rs` — `load_capabilities_from_{str,path}`: closed evaluation of a `.ral` profile to the written `Grant`; `apply_session_profiles` resolves each and pushes them as peers.
- `grant/spawn.rs` (`SpawnGrant`) is [[map/core/transport|transport]]'s; the shell adapter `Shell::{locate, judge, check, sandbox_projection}` is in `runtime/state/checks.rs`, mapped in [[map/core/shell-state|shell-state]].

## `core/src/own.rs`, `own/`

- `own.rs` — files a program touches on its own account, outside any grant: `OwnDir`, `UserFile`, `read_named`, `read_named_source`, `read_laid` (a file that anybody may have laid there), `open_named`, `kind_named`, `write_named`, `download` (a new file in the user's folder, with the mark that macOS and Windows have for one from elsewhere); authority comes from `Ungoverned`, actions use `fact::OwnAct`, and `OwnError` (including `NoXdgBaseDir`) wraps into `io::Error` via `IoCause` so `io` never depends on `own`.
- `OwnDir::{xdg_existing, xdg_fresh, position}` — uncached XDG lookup, with creation only in `xdg_fresh`, and the held directory's resolved position.
- `OwnDir::{create_dir, try_stat}` — exclusive directory creation, and a stat that tells absence.
- `OwnDir::{write_new, write_beside, replace, store}`, `UserFile::{seed, replace}` and `write_named` take the bytes and the name, and end in `StagedWrite::land` ([[map/core/path|path]]), so at the name the file is whole or as it was. `write_new` refuses a taken name, syncs the directory and returns the read-write handle; `write_beside` takes the next number where the name is taken, and leaves the sync of the directory to its caller. What is written in place is a lock or a journal (`open_write`, `append`), which goes to the disk by `sync_file`.
- `own/site.rs` — `Silent::{Read, Write}` mark the authority mints; `Silent::ListEntryName` marks the Unicode check for listing entries.

## See also

[[design/grant|grant]], [[design/authority-tables|authority-tables]], [[design/capability-freeze|capability-freeze]], [[internals/exec-judgment|exec-judgment]], [[internals/capability-enforcement|capability-enforcement]], [[related/access-control-algebra|access-control-algebra]].
