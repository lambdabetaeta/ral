---
name: exarch-sandbox
description: How to write a personal exarch sandbox rule (in `config.ral` or an `--extend` file) and where it goes. Use when a command fails with "denied by grant", "denied by active grant" or an OS-sandbox hint, when the user asks why exarch cannot read, run or reach something, or when they want exarch to have more (or less) authority by default.
---

# Personal sandbox rules for exarch

Your authority is a grant the user chose: the default (`reasonable`) with what the
two `config.ral` files allow and deny, met with any `--base`, optionally widened by
`--extend FILE` and narrowed by `--restrict` files. Widening it is the user's
decision, never yours. Explain the denial, and propose the smallest rule that fixes
it: with `exarch-config`, which asks the user and, at a yes, holds from your next
command; where that is refused (a helper, no window, shells at a place or in a
machine), say where the rule goes, and let the user add it. Never route around a
denial meanwhile.

## What is in force

Your prompt's Host section lists the grant, layer by layer, with the legend.
The user's banner shows `base` and `extend`. The two files are
`~/.config/exarch/config.ral` and the project's `.exarch/config.ral`; of the
latter only what the user has approved holds, whatever its text says now.

## Reading a denial

- `… denied by grant` names a path; `… denied by active grant` names a command.
- An OS-sandbox hint lists the kernel's lines, then says which part of a grant
  withholds what: `read` or `write` a path, `run` a program, `net` the network,
  `gpu` the GPU. A pathname socket needs its place written, e.g.
  `` allow: [write: [`absolute /path/to/socket]] ``; a deny still wins. A grant
  that leaves writing everywhere but restricts `run`, `net` or `gpu` reaches none.
  Linux Landlock ABI < 9 does not enforce this pathname-socket limit.
  A service withheld by the base profile cannot be opened by a grant.
- The sandbox matches resolved paths. A file reached through a symlink, such as
  `~/.config/git/config -> ~/dotfiles/git/.config/git/config`, needs its real
  target granted; the hint already prints the resolved path.
- If an exclusion covers the path, no allowance helps; tell the user why the
  base excludes it instead of proposing a rule.

## On Windows

These fail in the sandbox, and no rule fixes them:

- `cargo new` fails at `.git`: pass `--vcs none`.
- On a Dev Drive (ReFS) git cannot find its folder, and `std::fs::canonicalize`
  fails.
- No program may list the folders above the project.
- A program can make no hard link and no junction.
- A rename relative to a folder handle fails, so Zig does not build.
- The clipboard cannot be read.
- Git Bash and other MSYS programs do not start, so `git clone` from a local folder
  and shell hooks fail.

While a command runs, a granted folder, or one above something denied, cannot be
renamed, moved or deleted, and a granted single file cannot be replaced.

A confined command needs Windows 11 24H2 with the updates of August 2026;
Windows Server has none.

## The file

A `.exarch.ral` file ends in a record written out, as below; a `config.ral`
returns a map with the same `allow` and `deny` beside its other words. Every key is
optional; an omitted key changes nothing. Write the `allow:` and `deny:`
tables out too: bind or compute their lists, not the tables themselves.
`return $profile`, spread profiles, and decoded whole profiles are refused before
anything runs. `return ()` states nothing; an empty file is refused, and a
final `let` is not a profile. See SPEC §21.5 for the host-file rule.

```ral
return [
  allow: [
    read:   [`home dotfiles/git],    # places readable
    write:  [`home builds],          # places writable (and so readable)
    run:    [`name rg, `dir `homebrew, `absolute /opt/tool/bin/tool],
    env:    ['GITHUB_TOKEN'],        # variables passed on from outside
    editor: [`read],                 # line-editor verbs: `read `write `tui
    shell:  [`chdir],                # session verbs: `chdir `detach
  ],
  deny: [                            # wins over every allowance
    read:  [`home .aws],             # neither read, written nor run there
    write: [`home builds/keep],      # read there, never written
    run:   [`name curl],
    net:   [`any],                   # withhold the network
    gpu:   [`any],                   # withhold the GPU
  ],
]
```

Places, frozen at launch: `` `home SUB ``, `` `xdg-config SUB `` (likewise
`xdg-data`, `xdg-cache`, `xdg-state`, `xdg-bin`, honouring `XDG_*_HOME`),
`` `cwd SUB `` (the launch directory), `` `gitdir SUB ``, `` `scratch SUB ``
(the environment variable `EXARCH_SCRATCH`), `` `tempdir SUB ``,
`` `absolute P ``. `.` is the anchor itself. Read environment variables with
`env`. Prefer an anchored place to `absolute`, so the file travels between
machines.

`env` names variables that exarch was started with: none is given unless listed, as in
`allow: [env: [NAME]]`, but for the common ones (`PATH`, `HOME` and the like). What a script
sets with `within [env: …]`, or exarch itself, is not judged.

What `run` takes: `` `name git `` (as `PATH` finds it at launch), `` `bundled ``
(every tool built into ral, and no host file), a place naming one file,
or `` `dir PLACE `` and `` `dir SELECTOR `` for every program under a
directory. Selectors name tool roots: `system`, `homebrew`, `path` (each `PATH`
entry), and per-ecosystem ones such as `rustup`, `cargo`, `nvm`, `uv`, `pyenv`,
`ghcup`, `opam`, `nix`. Whatever may run may also be read. `` `any `` in an `allow`
list is every file, program or verb; `deny` takes it for `net`, `gpu` and verbs.

## Semantics that matter

- **Additive.** An extension's allowances join the base's; they never remove
  anything. What it denies is added too and always wins.
- **The base's exclusions stay.** Credential denies (`gh`, `op`, `gcloud`
  configs, exarch's own credentials, exarch's binary) cannot be undone by any
  extension; do not re-state them.
- **A deny is final.** `` deny: [net: [`any]] `` or `` deny: [gpu: [`any]] `` in a base
  cannot be undone by an extension, and one in an extension takes the network
  or the GPU away. `confined`, `minimal`, `read-only` and `edit-only` withhold
  the GPU; `reasonable` and `dangerous` do not. Windows cannot withhold it, and
  the prompt says so. Verb lists (`editor`, `shell`) join by union.
- **Silence permits.** A subject that the base's `allow` does not name stays
  unrestricted, whatever the extension adds: naming more never takes away. `--restrict` files apply after the extension and only narrow.
- **One extension.** Exarch takes a single `--extend` file per launch, beside the
  config files.
- **MCP servers** are named in `net`: ``allow: [net: [`mcp 'ADDRESS']]``. A saved
  token is sent to a server named in a file or `--extend` alone.
- **Writes end up run.** Caches are already redirected into scratch; never
  propose writing to `xdg-config`, `xdg-bin`, shell rc files or dotfiles. A
  writable directory that is also in `run` lets the agent plant a program.

## Choosing a base

`reasonable` (default: reads home configs and caches, writes the tree, runs
`PATH` and toolchains, network on), `edit-only` (edits, no build tools),
`read-only` (writes scratch only), `minimal` (system tools, tree, network; no
home), `confined` (the tree, offline), `dangerous` (no confinement; only inside
another boundary). Start from the tightest base the work allows and extend it;
do not reach for `dangerous` to fix one denial.

## Where it goes

- **A rule for every project** goes under `allow` or `deny` in
  `$XDG_CONFIG_HOME/exarch/config.ral`, else `~/.config/exarch/config.ral`
  (`~` is `%USERPROFILE%` on Windows). You cannot write that folder:
  ``exarch-config [file: `global, …]`` proposes it.
- **A rule for this project** goes in `.exarch/config.ral`, by
  ``exarch-config [file: `project, …]``. If you write the file yourself, it holds
  only once the user says yes to it at their next start in a terminal: tell them
  that, and that nothing has changed yet.
- **A rule for one launch** goes in a file such as `personal.exarch.ral` in the
  config directory, named as `exarch --extend FILE`. Not in a project tree:
  exarch hides an `--extend` file from the agent it is used for, and what it
  `use`s, but a launch that does not name it leaves it writable there. It should
  read no file of the project either.
- A folder or program outside the project that a link in it leads to is refused
  at launch, since an agent could have moved that link; the message gives the
  line to add, which names where it leads.

## Checking a rule

A grant only narrows, so you may try a record's syntax in your own shell
safely: `grant [allow: [read: [`home dotfiles/git]]] { echo ok }`. The user can
check the file itself with `ral --norc --capabilities FILE -c 'echo ok'`, and
exarch refuses to launch on a malformed `--extend`, naming the file and the fault.

## Worked example: symlinked dotfiles

On macOS, `~/.config/git/config` links into `~/dotfiles`, so `git` fails with
"Operation not permitted" although `reasonable` reads `xdg-config`. The hint
lists `/Users/me/dotfiles/git/.config/git/config` under `read`.

```ral
return [
  allow: [
    read: [
      `home dotfiles/git,   # ~/.config/git links here
    ],
  ],
]
```

Granting `` `home dotfiles `` whole fixes every linked config at once and is
reasonable only if that tree holds no secrets: check for ignored files (shell
history, `.env`, keys) before proposing it, and grant per package otherwise.
