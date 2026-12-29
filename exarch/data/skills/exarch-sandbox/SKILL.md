---
name: exarch-sandbox
description: Sandbox rules for exarch. Use on "denied by grant", "denied by active grant", "grant does not allow" or an OS-sandbox hint, when asked why you cannot read, run or reach something, or to give exarch more or less authority.
---

# Sandbox rules

Widening your authority is the person's decision: propose the smallest rule, and
do not route around the denial. Your prompt's Host section lists the grants in
force.

## From message to rule

| message | missing | smallest rule |
|---|---|---|
| `grant does not allow read access to P` (or `write`) | an allowance | `allow: [read: [P]]` (or `write`) |
| `command X denied by active grant: …` | `run`, or `read` of the program | `allow: [run: […]]` |
| `'NAME' is set outside, and the grants here do not give it` | a variable | `allow: [env: ['NAME']]` |
| `fs read denied by grant: …`, or a grant's `deny: […]` is cited | a `deny` or base exclusion | say why; only removing the deny helps |
| a program's own `Operation not permitted`, `Permission denied` or `Read-only file system`, with an OS-sandbox hint | what the hint says: `read`, `write`, `run`, `net`, `gpu` | allow that |

`fatal: not a git repository: …/.git/worktrees/…` means a linked worktree under
`minimal` or `confined`, which leave out the main repository's `.git`. In the `--extend`
file allow it to be read, `` read: [`gitdir .] ``, or, to commit, written.

Example: `git` cannot read `~/.config/git/config`, a link into `~/dotfiles`.
The project's `config.ral` would gain:

```ral
return [
  allow: [
    read: [`home dotfiles/git],
  ],
]
```

Propose it with `exarch-config` (`explain exarch-config`): at a yes it holds from your next
command. Where that is refused, tell the person the line and the file.

Links resolve to real paths: grant the target, which the hint prints. Grant a
whole dotfiles folder only if it holds no secrets. A folder or program outside
the project that a link inside it leads to is refused at launch, with the line to
add.

A Unix socket at a path is reached by writing: `` write: [`absolute /path/to/socket] ``.
A service that the platform's own sandbox withholds, no rule opens.

## Where a rule goes

- Every project, or this one: a `config.ral`, by ``exarch-config [file: `global, …]`` or
  `` `project ``. `skill exarch-settings` says where each file is and when it holds.
- One launch: `exarch --extend FILE` adds (one file); `--restrict FILE` only
  narrows (any number). Keep the file outside the project.

## The record

```ral
return [
  allow: [
    read:   [`home dotfiles/git],     # places
    write:  [`home builds],           # places; also readable
    run:    [`name rg, `bundled, `dir `homebrew, `absolute /opt/tool/bin/tool],
    env:    ['GITHUB_TOKEN'],         # names, as strings
    editor: [`read],
    shell:  [`chdir],
  ],
  deny: [
    read:  [`home .aws],              # neither read, written nor run
    write: [`home builds/keep],       # read, never written
    run:   [`name curl],
    net:   [`any],
    gpu:   [`any],
  ],
]
```

`explain grant` gives every form each subject takes: all the anchors for places, and every
`dir` selector for the programs of a package manager. An anchor is fixed at launch.

The file ends in the record written out; only its lists may be computed. An
empty file is refused.

## Rules that matter

- Allowances add and never remove. A `deny` wins everywhere and no extension
  lifts it.
- A subject that no `allow` of the base names stays unrestricted, except `env`:
  only common variables such as `PATH` and `HOME` are given unless named.
- Every base but `dangerous` hides the folders of `gh`, `op`, `gcloud` and `.dotnet/corefx`.
  exarch's credentials are hidden wherever files are restricted, and its binary
  cannot run where programs are.
- A folder both writable and runnable lets an agent plant a program. Do not
  propose writes to `xdg-config`, `xdg-bin`, shell startup files or dotfiles.
- A saved MCP token goes only to a server named in a `config.ral` or `--extend`;
  under `dangerous`, to any (`skill exarch-mcp`).

## Bases

| `--base` | gives |
|---|---|
| `reasonable` | default: home configs and caches read; project written; `PATH` and toolchains run; network, GPU |
| `edit-only` | project written; system and editing tools; no git; network |
| `read-only` | only scratch written; review tools and git; network |
| `minimal` | project written; system and project programs; no home; network |
| `confined` | project written; system and project programs; no home; offline |
| `dangerous` | no sandbox; only inside another boundary |

The middle four withhold the GPU (not on Windows). A base other
than `reasonable` stands beside the default: only what both allow is allowed.

## Elsewhere

- `dangerous`: the `config.ral` grants are ignored; `--extend` and `--restrict`
  still hold.
- `--vm`: the base alone allows. `config.ral` denials hold, except that a denial
  of files inside a shared folder stops the start (a `write` denial on a `:ro`
  folder is fine). `--extend` and `--restrict` are refused.
- `--at`: base and `config.ral` allow and deny apply there; `--extend` and
  `--restrict` are refused (`skill exarch-places`).

## Checking a rule

Test a record's form in your shell:
``grant [allow: [read: [`home dotfiles/git]]] { echo ok }``. The person can check
a file with `ral --norc --capabilities FILE -c 'echo ok'`.

## Windows

No rule cures these:

- `cargo new` fails at `.git`: pass `--vcs none`.
- On a Dev Drive, git cannot find its folder and path canonicalisation fails.
- Programs cannot list folders above the project, make hard links or junctions,
  rename relative to a folder handle (Zig does not build) or read the clipboard.
- Git Bash and other MSYS programs do not start, so cloning a local folder and
  shell hooks fail.

While a command runs, a granted folder, or one above something denied, cannot be
renamed or deleted, and a granted single file cannot be replaced. A sandboxed
command needs Windows 11 24H2 with the August 2026 updates; Windows Server has
none.
