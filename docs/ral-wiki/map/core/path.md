---
generated_at_commit: a20913dfd
generated_at_date: 2026-12-30
covers_paths: [core/src/path/, core/src/path.rs]
---

# Map: core / path

**`path/` turns names into held objects: the walk, handles and their judgment markers, identity and collision keys, rendering for OS rules, and display; this page points at its files.** `path.rs` documents each module and re-exports every item used outside `path/` as `crate::path::Item`; `tree`, `git` and `complete` are public namespaces. The shell-level walk entry `Shell::admitted_walk` (`shell/runtime/walk.rs`) is in [[map/core/shell-state|shell-state]].

## Lexical, reading no disk

- `lex.rs`, `lex/` — the lexer: `head.rs` parses a head once (`parse_bytes`, `Parsed`, `HeadKind`, `HeadSpelling`) and every head predicate projects from it; `anchoring.rs`, `fold.rs` (the `.`/`..` fold), `join.rs`, `name.rs`, `eligibility.rs` (`grant_eligibility`, `classify_subpath`, `AbsolutePathRefusal`, `RelativeSubpathRefusal`), `command.rs` (`names_a_path`).
- `rules.rs` — `PathRules`: which platform's rules a question is asked under.
- `forms.rs` — `CwdPath`, `LexicalPath` (`is_direct_discard`), and `GrantSpelling` (`from_path`, `new`, `as_path`, `shown`, `slashed`).
- `resolver.rs` — `Resolver::{resolve, resolve_named, anchor}`, the only makers of a `LexicalPath`.
- `abbrev.rs` — the written abbreviations `~` and `xdg:` (`Abbrev`), expanded once, never in a string (`expand_typed` alone, for what a person typed), and the fold back for a person's eye (`abbreviate_home`, `shown_at_home`); `basedir.rs` — `XdgKind`, `resolve_xdg_in`, `settings_trees`, `app_dir`; `whereabouts` (`resolver.rs`) walks to where such a folder is or would be, and `Trace::meets` (`identity.rs`) says whether a folder meets it ([[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]]).
- `device.rs` — the discard device, DOS reserved names and `portable_name`, a file name good on every system, and none that Windows acts on when its folder is merely shown; `namespace.rs` — `RemotePath`, `EnginePath` (whose machine a path names, [[invariants/a-remote-path-is-spelled-by-its-machine|a-remote-path-is-spelled-by-its-machine]]).
- `show.rs` — `shown`, `to_text`, `fold_for` ([[invariants/paths-are-shown-with-slash|paths-are-shown-with-slash]]); `complete.rs` — `PartialPath`, which asks its caller what a typed `~` or `xdg:` stands for (the engine's `Probe::BaseDir`).

## Physical, through held objects

- `handle.rs`, `handle/` — the physical resolver. `object.rs` defines `OpenDirectory`, `Dir`, `Located`, and the authority markers `Unjudged`, `Reading`, `Writing`, `Installing`; `object/{directory,read,write}.rs` define handle-relative operations; `resolve.rs` defines `walk`, `walk_dir`, `walk_lenient`, `walk_excluded` and `standing`, which tells what is absent from what cannot be seen; `trace.rs` defines `Trace`, `RealPath`, `ObjectId`, `ObjectStat`, `Step`; `exclusion.rs` defines `Excluded` (`evidence`), `ExclusionEvidence`, `Walked`; `names.rs` defines `EntryName`, `RootName` and the lossless `Datum` forms of `OsString` and `PathBuf`; `error.rs` defines `failure_trace`.
- `handle/{linux,macos,windows,unix}.rs` — per-host walk steps and held-directory rename. `Located::write_new`, for a free name, and a staged `>` both end in `StagedWrite::land`: flush, then rename. Each has an answer on every file system. `sync_file` asks a Mac's share, which has no full flush, for the plain one. Where Unix has no rename that refuses a taken name (NFS, a FAT disk on a Mac), an empty file made exclusively takes the name first, and is replaced; a kill between the two leaves it empty. Windows falls back to the older rename class. Linux also provides `mutable_by` for a held object and `kinds` for directory entry types.
- `identity.rs` — `RealPath::contains` (an allowance by position, names as stored), `contains_folded`, `same_folded`, `overlaps_folded`, `Excluded::matches` (an exclusion under `collision_key`), `command_name_key`, `MatchedBy` ([[internals/name-identity|name-identity]]).
- `canon.rs` — `twins`, the names one object answers to (firmlinks); `render.rs` — `render_real`, `render_objects`, `render_excluded`, `pinned_dirs`: the names a kernel sandbox rule may mention.
- `tree.rs`, `tree/` — `Walk`, the one directory-tree enumeration, judging each entry as it goes; `glob.rs` (`Glob`, a `Filter` automaton) and `ignore.rs` (the ignore rules).
- `which.rs` — the one `PATH` search: `SearchPath`, `Candidate`, `locate`, `path_dirs`. A candidate is walked in one way (`entries`): its folder once for the spellings of a name, then each spelling from there. `SearchPath::candidates` gives a command's lookup every one, a miss too, up to the one taken, and remembers nothing. `SearchPath::programs` gives a grant the programs among them for each of its many names: each folder is listed once, and only a name that it may hold, by the collision key or a Windows 8.3 name, is walked, as the polarity of the rule walks (`Walked::program`); one that cannot be listed is asked for every name. The list lasts no longer than the grant's resolution. `path_entries` is the one splitter and drops an empty element on every platform, so a stray `:` or `;` never puts the cwd on the search list (`.` is honoured as written); a relative entry anchors to the shell's cwd cell, or is dropped with none; on Windows each `%PATHEXT%` suffix is appended to the name (`build.ps1` tries `build.ps1.EXE`, never `build.exe`).
- `git.rs` — `work_tree_chain`, and `instruction_chain` for `AGENTS.md` and skills; discovery of the repository's git directory for `gitdir` grant paths; `shebang.rs` — a `#!` line; `procfs.rs` — a pinned descriptor's `/proc` name.
- `site.rs` — the typed sites that lift a clippy ban inside `path/`.

## Enforcement

`clippy.toml` bans `Path::starts_with`, `Path::is_absolute`, `Path::display`, `Path::to_str` and friends outside `path/`; `lint/tests/arch/sites.rs` checks the typed sites. In-crate tests sit under `handle/tests/`, `lex/tests.rs` and `tree/tests.rs`; live-sandbox assurance is in `core/tests/integration/assurance/`.

## See also

[[internals/path-judgment|path-judgment]], [[internals/name-identity|name-identity]], [[invariants/grants-judge-objects|grants-judge-objects]], [[invariants/a-handle-is-used-only-as-far-as-it-was-judged|a-handle-is-used-only-as-far-as-it-was-judged]], [[decisions/261021_one-path|one-path]], [[map/core/authority|authority]].
