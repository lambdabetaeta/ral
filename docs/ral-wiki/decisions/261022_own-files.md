---
status: active
verified_at_commit: 3c5f15b2ab7c7927404fcfb32f9ee3186ece26f9
verified_at_date: 2026-12-21
anchors: [OwnDir, OwnDir::xdg_existing, OwnDir::create_dir, OwnDir::try_stat, OwnDir::publish, UserFile, OwnError, Ungoverned, walk_dir_made, AccountHome, ProfileResolver, GrantResolver::with_scratch]
---

# Own files

**The files a program touches on its own account, outside any shell, are reached only through `ral_core::own`, with one authority and one layout rule: the config home holds only what the user writes.** It completes [[decisions/261022_typed-sites|typed-sites]], whose commonest remaining exemption was a program opening, writing or deleting its own file.

## Context

- exarch's config, state, tokens, keys, caches, records, logs and scratch; ral's rc, history and crash log; synod's rootfs cache; core's DACL stamp store: no grant judges them and no card is raised, since no model named the object.
- **No controlled write path.** `Ungoverned`, the user's own authority, was read-only, so each site rebuilt open, atomic write, owner-only mode and cleanup, differently: files written in place were truncated by a crash, a secret writer applied `0600` only on creation, an atomic writer used a fixed temp name and never synced its directory.
- **A temp fallback.** With no XDG base a program fell back to `$TMPDIR/<app>`, a predictable name anyone can squat, and session scratch held gigabytes of tool caches on a RAM-backed `/tmp`.
- **A config home that collects secrets.** A user who links `~/.config/exarch` into a dotfiles repository would commit `keys.json` and the shell history.

## Decision

- **Three addresses, one per way a file is named:**
  - `OwnDir`, what the program keeps (state, tokens, logs, caches, records, scratch): built only by `OwnDir::xdg(app, kind)`, children by one `EntryName` each, no link followed beneath the root, full management (`load`, `store`, `open_write`, `create_fresh`, `rename`, `remove`, `list`, `make_dir`, `within`, …);
  - `UserFile`, a file the user writes at a place the program chooses (the rc, `config.ral`, house rules): built from compile-time names only, links followed and resolved afresh per operation, so `replace` stages beside the file a dotfile manager's link reaches and leaves the link alone;
  - the user-named functions (`read_named`, `read_named_source`, `open_named`, `kind_named`, `create_named`, a new file only): they take any path, so `clippy.toml` bans them all, and each caller is a typed site whose `Silent` variant says why the name is the user's and not a model's.
- **One authority.** `Ungoverned::write` is crate-private, and its only caller is `own.rs`, at the two minting points `reading` and `writing` (`Silent::{Read, Write}`). **Only `own` mints ungoverned write authority**: clippy bans `Ungoverned::{read, region, write}` everywhere else.
- **No constructor from a path.** Roots and names are static constants and an `XdgKind`. `OwnDir::within(path)` is positional: it walks `path`, takes its real position relative to the root's, and descends from the root's held handle, so it returns only a descendant of that root, whatever the spelling. Types restrict where, not who asks: code feeding a model's string to `make_dir` would still write ungoverned, and only review stops that.
- **No syscall sites in `own.rs`.** Every operation is a primitive of the `crate::path` walk: `walk_dir_made` (makes each absent name owner-only, refuses a name a link spliced in), `Dir::target`, `Located::{stage, open_data}` with a `Visibility` (`Secret` is owner-only on every host: `0600`, or a protected DACL naming the owner alone), and `Located::{remove, rename}`. A tree is removed by descending without following links.
- **The layout rule.** The config home holds only hand-authored files; everything a program keeps lives in state, cache or data ([[design/exarch-config-dir|exarch-config-dir]]), so a linked config folder is safe to commit. `keys.json` and ral's history live in the state home.
- **Ordinary roots are cached by spelling.** Read-only discovery walks an existing root afresh without creating or syncing it.
- **Absence, exclusivity and publication are distinct.** A strict lookup reports absence separately from a failed walk. Exclusive directory creation refuses an occupied name. Publishing a new file syncs its staged contents, installs it without replacing an entry, then syncs the containing directory where supported; it returns the installed file's held read-write handle.
- **Errors say what to do.** `OwnError` (`NoXdgBaseDir`, `NoCwd`, `Linked`, `Dangling`, `Outside`, `Io`, `Json`) names the place and, where the user can act, the remedy.
- **The environment has one reader:** `ral_core::host::{var, var_os, vars_os, temp_dir}`, which every `std::env` ban names. Locks restating outside state keep poison ([[invariants/poison-is-ignored-unless-the-lock-restates-the-outside|poison-is-ignored-unless-the-lock-restates-the-outside]]).

## Rejected

- **A fourth authority marker** (an `Owned` kept on descent): restates in a type what the private fields of `OwnDir` and `UserFile` already guarantee.
- **Keeping the temp root** with ownership by `<app>-` name prefixes: keeps squattable names in a shared directory and tool caches on a RAM-backed `/tmp`.
- **Refusing a link at `config.ral`:** synod's accounts screen could not rewrite a per-file dotfile link.
- **A shim for the old locations of `keys.json` and the history.**
- **A general `process::exit` helper:** each exit rests on a different fact; only the duplicated served-role exit folds into `exit_if_served`.

## Consequences

- **Scratch lives in `$XDG_CACHE_HOME/<app>/scratch/`**, on disk and owned by type, not by name. The grant vocabulary has a `scratch` place, and the restrictive profiles use it alone for session temp, with `$TMPDIR` under it and no `tempdir` or `/tmp` grant ([[decisions/261027_unix-sockets-follow-writes|unix-sockets-follow-writes]]).
- **The scratch is carried as a spelling**, like `home` and `cwd`: `GrantResolver::with_scratch` takes it, the engine root sets it from the host-authored root attach's `$EXARCH_SCRATCH` (never from the overlay, so `within [env: …]` cannot redirect it), and a spawned child restores it, so `ProfileResolver` takes a `GrantResolver`. A held directory would have needed a process-wide registry and left synod's guest without scratch. Plain ral sets none and refuses `scratch` by name.
- **No temp directory stands in for a missing home.** Where no `HOME` is bound, ral's own bases take the account's home from the user database (`AccountHome`), so `env -i`, cron and systemd units work; past that, `NoXdgBaseDir` says what to set. Bases, held roots and credential denies agree by construction.
- **`OwnDir::load` and `store` are one typed JSON pair**, over `JsonDecode` and `JsonEncode`, so a refusal is a typed syntax, decode or encode cause naming the file. A plain serde representation crosses as `Structural<T>`, which names the caller's audit that no validator lies beneath it and its encoding is total.
- **`OwnDir::load` reports errors**: `Ok(None)` means only that nothing is there. A caller that wants a corrupt cache read as none says so with `.ok().flatten()`. **A `Secret` store read in order to be written back aborts on a failed read**: never write over a store that could not be read.
- **Production code cannot open own state at a test-supplied path.** Test doubles sit behind `cfg(any(test, feature = "test-util"))`, built on `OwnDir::for_test` and `OwnDir::temp_for_test`.
- **Old files are neither read nor denied:** a stale `~/.config/<app>/keys.json` stays readable to an agent granted `xdg-config` until the user deletes it.
- **Limits:**
  - On Unix, unlink and rename address names under the held directory: a writer to that directory can swap an entry between walk and call. Own directories are `0700`. Windows renames by handle; it cannot certify the ordering of directory entries across power loss.
  - A replace through a link is atomic in the target's directory; a link retargeted meanwhile gets the change where it pointed when walked.
  - Names leave the handle where a consumer needs one (reedline's history file, vm-manager's targets, the editor's argv, `$EXARCH_SCRATCH`); `OwnDir::path` is that boundary, a spelling, not the walked position.
  - On Windows a held directory and its ancestors are pinned against deletion while held, for a root the life of the process.
  - `MarkOfTheWeb` keeps its own site: an NTFS stream, which `EntryName` cannot name.

## Where

- `core/src/own.rs`: `OwnDir::{xdg_existing, create_dir, try_stat, publish}`, `UserFile`, the user-named functions, `OwnError`, `reading`, `writing`. `Structural`: `core/src/data/json.rs`.
- `core/src/path/handle/`: `walk_dir_made` and `Dir::target` (`resolve.rs`), `Visibility` and `Located::{stage, stage_vacant, open_data, remove, rename}` and `StagedWrite::publish_vacant` (`object/write.rs`).
- `Ungoverned`: `core/src/authority/policy/fs.rs`. The bans and their replacements: `clippy.toml`. The typed-site scan: `lint/tests/arch/sites.rs`.
- `ral_core::host` (`core/src/host.rs`): the environment reader and the account-home fallback.
- `GrantResolver::with_scratch`: `core/src/authority/grant/freeze.rs`; `ProfileResolver`: `core/src/shell/grant/spawn.rs`; exarch's roots and scratch: `exarch/src/{app,app/scratch}.rs`.
- See also [[internals/session-record|session-record]].
