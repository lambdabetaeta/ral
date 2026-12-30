# exarch capability profiles

The short form is the agent's [sandbox skill](data/skills/exarch-sandbox/SKILL.md).

Every program exarch runs is evaluated under a capability profile. The
default is `reasonable` with what the [config files](README.md#config-files)
allow and deny. `--base` names one of the six profiles built into the binary.

A profile controls:

- which programs may run;
- which paths may be read or written;
- whether the network is available;
- whether the GPU is available.

The host installs this boundary around every run. The model can use the
authority it receives, but it cannot widen it.

## Choose a profile

- **For ordinary coding:** use `reasonable`.
- **For patches with fewer tools:** use `edit-only`.
- **For review or investigation without project changes:** use `read-only`.
- **For a small base you intend to extend yourself:** use `minimal`.
- **For an offline build or transformation:** use `confined`.
- **For a VM, container, or wholly custom restriction:** use `dangerous`.

These profiles overlap; they are not a single scale from “safe” to “unsafe”.
For example, `read-only` protects the project from writes but keeps the network
on, while `confined` turns the network off but allows project writes.

| profile      | network | project       | reads beyond the project                  | executable surface                                  |
|--------------|---------|---------------|-------------------------------------------|-----------------------------------------------------|
| `dangerous`  | inherit | inherit       | inherit                                   | inherit                                             |
| `reasonable` | on      | read + write  | broad config, state, and toolchain caches | `PATH`, system roots, package-manager toolchains, named tools |
| `edit-only`  | on      | read + write  | broad config and toolchain caches         | system and editing tools; Git denied                |
| `read-only`  | on      | read only     | broad config and toolchain caches         | project, Homebrew, `/usr/local`, `xdg-bin`, system and review tools, Git |
| `minimal`    | on      | read + write  | none                                      | system roots, project, and scratch                  |
| `confined`   | off     | read + write  | none                                      | system roots, Homebrew, `/usr/local/bin`, project, and scratch |

### `reasonable` — everyday coding

This is the default: broad enough to edit code, run tests, fetch dependencies,
and use installed development toolchains.

- **Reads:** the project and Git directory, scratch, XDG config/data/cache/state
  directories, common toolchain caches, user toolchains, and macOS
  `~/Library/Caches`.
- **Writes:** the project and Git directory, and scratch. No cache is writable, and neither are persistent config, data, state,
  user binaries, SSH keys, and system directories: see
  [Build-tool caches](#build-tool-caches).
- **Programs:** commands resolved through `PATH`, platform tool roots, the
  directories of every package manager it knows (`rustup`, `cargo`, `go`,
  `pyenv`, `nvm`, `homebrew`, and so on; see
  [Package-manager selectors](#package-manager-selectors)), project and scratch
  executables, and a named set of everyday tools.
- **Network:** on.

Interactive shells are not singled out: `bash` and `zsh` are admitted through
the same `PATH` and system-root entries as any other binary. What a shell can
do here is what this profile allows, so denying it by name would steer rather
than confine. Use `minimal`, which denies both, when the ban must hold.

`~/.dotnet` runs, and so is read, wherever .NET is installed; its `corefx`
subtree holds .NET's certificate store, private keys included, and is denied.

Git works locally, including unsigned commits, and in a linked worktree too: the Git
directory is then the repository's own, usually the main checkout's `.git`, and nothing
else of that checkout is given. `minimal` and `confined` leave it out. Start exarch at the
root of the working tree for this: from a folder inside it the rest of the tree is not
given, and on Linux git then finds no repository. SSH and GPG keys are not
readable, so SSH pushes and signed commits fail unless you deliberately extend
the profile. On macOS, an HTTPS push may still use credentials held by the
Keychain because that service is reached outside the filesystem.

`reasonable` is a practical coding boundary, not a secrecy boundary around the
whole home directory. It deliberately reads broad XDG config, data, and state
surfaces. Known credential directories for `gh`, 1Password, and Google Cloud
are denied, but if other home data must remain private, start from `minimal` or
add a restriction. exarch's and synod's own credential files — the keychain
fallback and all three services' OAuth tokens under the XDG config and state homes —
are denied too, by every profile that restricts the filesystem, so an agent
cannot read the key that pays for its own session.

### `edit-only` — patch and refactor

Use `edit-only` when the agent should change source files with fewer developer
tools available than `reasonable`.

- It reads the project, common XDG directories, and common toolchain caches.
- It writes only the project and scratch.
- It keeps the network on for remote context.
- It admits system tools, Python, search, patch, archive, and network
  utilities, but no executable in the project or scratch: a directory that is
  both writable and exec-admitted can be handed a copy of a denied tool under
  another name, and nothing in ral freezes it against that (see
  [What exclusions cannot do](#what-exclusions-cannot-do)).
- It denies Git and interactive shells.

The denies hold only where the project's write region covers no directory the
profile runs. Launched from the project directory that is so. Launched from
`~`, `` `cwd . `` is the home directory, which covers `` `dir `xdg-bin . ``
(`~/.local/bin`): that directory is runnable and now writable, so a child can
author a program there, including one you later run from your own `PATH`
outside any sandbox, and the Git and shell denies there become advisory to
descendants. Launch `edit-only` from a project directory.

To see which folders a profile leaves both writable and runnable, push it as
a session layer under an open audit trail; the trail then holds one `deputy`
check per finding:

```text
ral --audit --capabilities exarch/data/edit-only.exarch.ral -c true
```

Run from `~`, this records a `deputy` check for `~/.local/bin`.

The name describes the intended job, not a proof that no build can execute: a
build tool under a system root still runs. If “no builds” is a hard
requirement, add an explicit `--restrict` file for the executable surface you
want.

### `read-only` — review and investigate

`read-only` can inspect the project and run review tools, but it cannot modify
the project tree. Writes are limited to scratch.

Git is available for `log`, `show`, and `diff`; commands such as `commit` fail
at the filesystem boundary. The repository's Git directory is read from a
linked worktree too; as under `reasonable`, start at the root of the working tree. Tools that
insist on writing into the project may also fail and should be pointed at the
directory named by the environment variable `EXARCH_SCRATCH` where possible —
writable but not exec-admitted, so a binary written there cannot then be run.

`apt-get` is denied: installing is not reading. In a machine `apt install` is
therefore refused, while `apt search` and `dpkg -l` still run.

The profile still has network access and broad reads of config and toolchain
caches. “Read-only” describes project mutation, not confidentiality or
network isolation.

### `minimal` — a small base to extend

`minimal` is the smallest useful starting point for a custom profile.

- **Reads:** project and scratch only.
- **Writes:** project and scratch.
- **Programs:** platform system roots, project executables, and scratch
  executables.
- **Network:** on.

It does not grant reads of home-directory config, XDG data, or toolchain
caches. Interactive shells are denied, although `sh` remains available. On
Unix, a Git binary under a system root may run, but Git config is not readable;
the supplied extension adds Git config and admits Git wherever it is installed:

```text
exarch --base minimal --extend exarch/examples/git.exarch.ral
```

`minimal` leaves Homebrew and every other package manager unlisted; add
their tools with `--extend` (a file allowing `` `dir `homebrew ``, or
`` `dir `rustup `` and `` `dir `cargo ``). Other system roots remain
platform-dependent.

### `confined` — offline build jail

`confined` is for compiling or transforming one tree without network access.
It is shaped after
[BrianSwift/macOSSandboxBuild's `confined.sb`][confined-sb].

- **Reads and writes:** project and scratch only.
- **Programs:** platform system roots, `` `dir `homebrew `` where Homebrew is
  present, `/usr/local/bin`, project executables, scratch executables, and the coreutils built into the binary.
- **Network:** off.

`rm`, `mv` and `truncate` are admitted like any other tool. What a confined
agent can destroy is settled by the write paths above, which stop at the project
and scratch; withholding the commands as well would break `make clean` without
protecting a single byte the path check does not already hold.

The platform supplies runtime and toolchain paths needed by the sandbox. On
macOS, that includes Command Line Tools and Xcode, so a compiler can reach its
assembler and linker without granting the rest of the home directory.

[confined-sb]: https://github.com/BrianSwift/macOSSandboxBuild/blob/master/confined.sb

### `dangerous` — ambient authority

`dangerous` applies no restriction. Agent programs receive the same ambient
authority as commands typed at your own prompt.

Use it when another boundary already exists, such as a disposable VM or
container.

Under bare `dangerous` exarch pushes nothing, so the agent can start exarch. A
restriction of files brings the exclusion of the credential files; a
restriction of programs brings that of exarch's own binary, by the path it was
started from, which every spawned agent inherits. The agent then loses exarch
as a process (by path, by a name that resolves to it, or through `sh -c`); it
keeps evaluating ral in its own shell, and bundled tools still run. On Linux a
program created during a launch directly in a directory on the path to
exarch's binary (`/`, `~`, `~/.cargo`, `~/.cargo/bin` for a cargo install)
runs from the next launch on. The exclusion is a guardrail: another install of
exarch or ral in a folder the grant admits still runs, as does a copy in a
folder that is both writable and runnable; on Windows, which has no kernel
exec layer, it is the in-process guard's alone.

`dangerous` is also the starting point for a profile written entirely as a
restriction:

```text
exarch --base dangerous --restrict mine.ral
```

## A base beside the default

`--base NAME` does not replace the default; it stands beside it, and only what
both allow is allowed. So `--base read-only` writes nothing, whatever a project's
file was once given, and still has the variables and the denials of the files.
The narrower profiles lie within `reasonable`, so `--base minimal --extend
git.exarch.ral` means what it says. Naming `reasonable` changes nothing. The
price is small:

- `reasonable`'s four denials (the folders of `gh`, `op` and `gcloud`, and
  `.dotnet/corefx`) hold under every base but `dangerous`, also against an `--extend`;
- what makes `reasonable` refuse to start, such as a `PATH` holding the whole
  home, does so under `minimal` too;
- the agent's prompt lists two grants.

`dangerous` is no narrower profile but the absence of a sandbox: neither config
file's `allow` or `deny` holds under it, only what you type beside it.

In a virtual machine (`--vm`) the base alone says what is allowed, since a config
file speaks of this computer. Its denials of programs, the network, variables,
the GPU and verbs hold there too. A denial of a file, or of a program by its
place, cannot hold in a shared folder, whose every file programs there reach:
if a file denies one in a folder that the machine would share, the start is
refused, and names the denial. A denial of writing holds in a folder shared
read-only.

## Compose a profile

The config files extend the default, and an optional `--extend` file extends both
the default and a narrower base beside it; every later layer restricts. Their
allowances and exclusions join before any `--restrict`:

- an allowance never removes permission, on any subject;
- a `deny` always wins, over every allowance and regardless of how
  specific the allowance is: an exact file or a deeper directory inside an
  excluded directory does not run, and neither does a carrier or the dynamic
  linker;
- `env` is the exception to the next point: the grant that exarch starts from
  says `env: []`, so a variable outside the common set (SPEC §12.6a) is given
  only where `allow: [env: [NAME]]` names it. The file that says so is told to the
  model, and sees the common set alone;
- a subject that the base's `allow` does not name stays unrestricted, less
  what either denies:
  `--base dangerous --extend git.exarch.ral` stays unrestricted, and an
  extension with an exclusion yields "every
  request, less the exclusions";
- what the agent may rewrite, the working folder included, decides nothing the
  launch allows or denies: a denial, or a folder or program outside it, that is
  reached through a link there stops the launch, which prints the line that says
  where it leads. Put that in the extension, or in the restriction that the
  message names. A `` `name `` passes over such files;
- verb lists join by union too: an extension can add a `shell` or `editor`
  verb to a base's `allow` that lacks it, but not restore one that the base
  denies (`` deny: [shell: [`detach]] ``), and a base whose `allow` does not
  name `shell` or `editor` keeps every verb that it does not deny.

Any number of `--restrict` files then narrow the result. They are peers under
one ceiling, the default and the base as above: each means what it would mean alone on that
ceiling, and the agent may do only what every one of them allows, so their order
does not matter and repeating one changes nothing:

```text
stack = [ { default ◁ config ◁ extension, base ◁ extension }, { restriction₁, restriction₂, … }, exarch's own layers ]
```

A restriction that speaks of files can read the programs that the ceiling and
its own `run` let run, never those that only another restriction names. Over
`--base dangerous`, whose ceiling names no program, a file that restricts only
programs and another that restricts only files therefore refuse every program that
the second does not read: put the two in one file. A grant nested later
narrows each restriction alike: running makes a program readable to it only
where the ceiling or every restriction names the program.

A refusal that cites an exclusion says that an allowance cannot override it
and points at the policy that imposes it; `--extend` cannot lift it.

A launch on Windows is refused when the filesystem region holds every path, as
under any grant that only denies files, for reading or for writing:
`dangerous` with such a denial from `--extend`, or with a restriction file that
only denies (a restriction of files also brings exarch's denials of its own file
and of its credential files). Windows' sandbox is told of places one by one, and no
list names every drive; grant the folders the program needs instead. The
in-process guard still judges, and in-process work is unaffected.

Each file is frozen as it loads: the places `` `home ``, `` `xdg-* ``, `` `cwd ``,
`` `tempdir ``, `` `scratch ``, `` `gitdir ``, and the `dir` selectors (`` `path ``, `` `system ``, the package managers) resolve to
fixed paths for that session before the capabilities are composed. Changing the environment later cannot move those grants.

Two of them are read from a source the session does not author, and each is
checked rather than trusted. An `` `xdg-* `` place must land under the home directory.
A `` `gitdir `` in a worktree or submodule — where `.git` is a file or link naming the real
Git directory — is followed only as far as a Git directory that names the
working tree back, since that entry sits in the tree the agent may write. It must name it
by a path that no link is on, as `git worktree` writes it: after you move a worktree and leave a link
in its place, run `git worktree repair` in it. From a
linked worktree's own directory it goes on to the repository's, usually the main
checkout's `.git`, and only where the first is `worktrees/NAME` in the second. A
pointer nothing claims refuses the session and names both paths.

Wherever the files are restricted, a restriction file is itself denied, so the agent
cannot rewrite the file that defines its boundary. exarch's and synod's own
credential files sit on the same footing: denied wherever the effective grant
restricts the filesystem at all, so an agent can never read the key that pays
for its own turn. The state folders of both, where the logs are, are denied for
writing there: a log may be read, but `--resume` believes what it says of the
sandbox.

A typical custom setup starts small, adds trusted build tools, then confines
the result to the project:

```text
exarch --base minimal --extend build-tools.ral --restrict project.ral
```

## Platform tool roots

The `` `dir `system `` target expands to the platform's live tool roots:

- `/usr/bin` and `/bin`, plus the toolchain roots present, on Unix; Homebrew is
  the separate `` `dir `homebrew `` selector (`HOMEBREW_PREFIX`, else
  `/opt/homebrew` or `/home/linuxbrew/.linuxbrew`, where they exist);
- `%SystemRoot%\System32`, Windows PowerShell, and Git for Windows' `usr\bin`
  when present, on Windows.

macOS also supplies Command Line Tools and Xcode paths at the sandbox layer.
Unix-only path entries are discarded on Windows rather than making the whole
profile fail to load. The audit trail (`ral --audit --capabilities FILE -c true`) therefore
reports only grants the current platform can back.

## Package-manager selectors

Besides `` `dir `system ``, `` `dir `NAME `` names where a package manager runs
programs from: `rustup`, `cargo`, `go`, `pyenv`, `nvm`, `uv`, `poetry`, `conda`,
`sdkman`, `homebrew`, `scoop` and many more. A refusal of an unknown name lists
them all, and the table behind them is `core/src/authority/grant/toolchains.rs`. Each
manager is a few locations, each with environment-variable overrides and
defaults:

- the first usable override chooses the location (non-empty and absolute;
  `CARGO_HOME`, `GOPATH`'s first entry, `PYENV_ROOT`, …), else its defaults do;
- only directories that exist are kept. An override naming a missing directory
  yields nothing, not the defaults; an absent manager allows nothing;
- overrides are read from the host process environment, never from the session's
  variables, so the redirects below do not move a grant, and never from a tool's
  own configuration files: name such a directory with `` `dir `absolute ``;
- an override that names the filesystem root, the home or an ancestor of it
  refuses the session, naming the variable: running reads would make it a read of
  everything. `GOPATH=~`, which chooses `~/bin`, is fine.

A location is the narrowest directory that holds what runs, and a directory a
selector runs is readable. So `reasonable` lists no read entry for them, only
caches and registries. `homebrew`, `macports`, `nix` and `pkgsrc` are
system-wide prefixes, and every restricted read can read them where they exist.

## Build-tool caches

No profile writes a cache that the user's own tools read. This is hygiene:
sessions never contaminate each other or your caches (cargo's unpacked sources,
Go's module and build caches, Maven's repository, uv's built wheels, Bun's
cache), and a scratch dies with its session. It is not a barrier against a
hostile agent while the project and `.git` stay writable: the sandbox bounds
what a session does while it runs, not code it leaves in the project, such as
`.git/config`, hooks or build outputs, that you later run unconfined. Only
reviewing its work, or confining your own builds, closes that (wiki:
`design/sandbox-limits`). So every cache a session writes lives in the
directory named by the environment variable `EXARCH_SCRATCH`, which no later
session has, and builds start cold. Read the variable in ral with
`env`. `reasonable`, `edit-only` and `read-only` read `` `xdg-cache `` and
`~/Library/Caches`.

When the session starts, exarch replaces these variables, whatever was
inherited, with a value under the scratch:

| variable                 | tool                                             | value under the scratch          |
|--------------------------|--------------------------------------------------|----------------------------------|
| `TMPDIR`                 | every program's temporary files                  | `tmp`                            |
| `TMP`, `TEMP`            | the same, on Windows                             | `tmp`                            |
| `XDG_CACHE_HOME`         | everything that honours it (uv, Deno, pre-commit, Yarn 1, Corepack, pip and Go's build cache on Linux) | `xdg-cache` |
| `CARGO_HOME`             | Cargo                                            | `cargo`                          |
| `GRADLE_USER_HOME`       | Gradle                                           | `gradle`                         |
| `GOPATH`                 | Go                                               | `go`                             |
| `GOMODCACHE`             | Go                                               | `go/pkg/mod`                     |
| `npm_config_cache`       | npm                                              | `npm-cache`                      |
| `GOCACHE`                | Go (macOS ignores `XDG_CACHE_HOME`)              | `go-build`                       |
| `PIP_CACHE_DIR`          | pip (macOS honours the XDG variable only from 26.2) | `pip`                         |
| `POETRY_CACHE_DIR`       | Poetry, including the virtualenvs it creates     | `poetry`                         |
| `pnpm_config_store_dir`  | pnpm 11                                          | `pnpm-store`                     |
| `npm_config_store_dir`   | pnpm 10 and earlier                              | `pnpm-store`                     |
| `BUN_INSTALL_CACHE_DIR`  | Bun                                              | `bun`                            |
| `YARN_GLOBAL_FOLDER`     | Yarn 2 and later                                 | `yarn-berry`                     |
| `MAVEN_ARGS`             | Maven 3.9 and later                              | `-Dmaven.repo.local=<scratch>/maven` |

A build therefore writes to disposable scratch instead of silently targeting a
real cache the profile does not permit. A tool in neither this table nor the XDG
world has its cache writes refused, and the refusal names the path.

- **`MAVEN_ARGS` is set outright.** A session ignores your own `MAVEN_ARGS`, as
  `CARGO_HOME` already hides `~/.cargo/config.toml` and `GRADLE_USER_HOME` hides
  `gradle.properties`. A Maven older than 3.9, a wrapper's pinned one included,
  ignores the variable, so its writes to `~/.m2` are refused.
- **pnpm's store moves.** pnpm records its store in a project's
  `node_modules/.modules.yaml`, so after a session's `pnpm install` your own next
  `pnpm install` there reports `ERR_PNPM_UNEXPECTED_STORE` and offers to rebuild
  `node_modules`; without a terminal it aborts, and `pnpm add` fails.
- **`RUSTUP_HOME` stays yours.** It holds the toolchains that run, not a cache,
  so it is not redirected: `cargo` in a session runs your rustup toolchains.
  They are read-only, so an install that a `rust-toolchain.toml` triggers,
  including a missing target or component, is refused as a write.
- **A scratch is set aside when its session ends**, and a later start deletes it.
  A session killed before that leaves its scratch to the next session's sweep.

One further variable is forced, though it relocates nothing:

| variable                       | tool  | value  |
|--------------------------------|-------|--------|
| `CARGO_NET_GIT_FETCH_WITH_CLI` | Cargo | `true` |

Cargo's bundled git speaks TLS through macOS SecureTransport, whose handshake
reaches securityd — the keychain service no profile admits — so a git dependency
otherwise fails as `ssl handshake -9808`, which cargo reports as a missing
revision. The `git` binary's TLS needs no such service, so cargo fetches through
it. A profile that denies `git`, such as `edit-only`, therefore cannot resolve
git dependencies at all.

## Reading, writing and running

- **Running and writing read.** Whatever a grant lets run by path, directory or
  name, or lets be written, may be read. A grant reads what it, and the grants
  enclosing it, let run; a nested grant never makes something readable by
  naming it in `run`. So a restriction that names files alone does not hide the
  tools an enclosing grant runs: a restrict file that allows reading only
  `` `cwd . `` leaves `cargo` in `~/.cargo/bin` runnable. To hide one, deny
  reading it; a `deny: [read: …]` over a run place refuses running it.
- **Programs that run through "every program"** (`run` not named, or
  `` `any ``) must still be readable: an unreadable program outside the reads is
  refused.
- **Allowances keep what they named.** A path allowance, to read, write or run,
  names the real path it resolved to when the profile loaded. A symlink put in
  its place later redirects nothing, and a launch whose allowed folder, or an
  ancestor, was replaced by a symlink is refused on Linux and Windows, naming
  it (it reaches nothing on macOS). Creating a granted directory after the
  grant, or `rm -rf dir && mkdir dir`, keeps working. Exclusions follow their
  names, so they catch whatever the name reaches now; a bare program name
  follows `PATH` afresh at each run. A grant whose real path is not valid
  Unicode is refused when loaded.
- **Interpreters under filesystem-only restrictions.** A trusted interpreter
  outside the reads starts its scripts under a restriction that speaks of files
  alone, as it already did under a restricted `run`.
- **ral itself is an ordinary file.** `ral -c`, `#!` ral scripts and
  `sh -c 'ral …'` run exactly where a grant admits ral, in the guard and the
  kernel; under an `allow: [run: …]` that omits it they are refused. Where a
  grant admits ral's folder (`reasonable` admits `~/.cargo/bin/`), a nested ral
  runs bound by the kernel alone: bundled-tool rules and verbs do not bind it.
  A `deny: [read: …]` of ral's binary refuses every bundled tool, which runs
  ral's image; a `deny: [run: …]` of it leaves bundled tools alone.
- **Every program, less the exclusions.** On Linux, a program created during a
  launch on the path to an excluded path does not run until the next launch,
  and under a restricted filesystem the sandbox's private `/tmp` runs nothing:
  `dangerous` with a restrict file that restricts the filesystem cannot run a
  program built in `/tmp`.
- **Activation reads what a policy means.** A layer that restricts nothing,
  such as a filesystem that writes the root and excludes nothing, activates no
  launch hardening. exarch pushes its credential layer, and the exclusion of
  each `--extend` and `--restrict` file, only where some filesystem restricts: `--base
  dangerous --extend` with a file that only allows gets none, and with one that
  denies files it does. Under unrestricted files both kinds of file are therefore
  editable by the agent.

## What exclusions cannot do

An exclusion names programs by path and name. It is a guardrail, not a wall: a
copy of a program, a newly written program or a script fed to an admitted
interpreter is a different request. ral does not freeze a run-admitted folder
that a broad write covers, with or without an exclusion. Any broad write over
a run-admitted folder lets a child write programs there, including ones you
later run from your own `PATH` outside any sandbox, and a name exclusion there
is advisory to descendants. The deputy findings name every such folder, and
list each writable island under a runnable folder (not a folder wholly
excluded on either side); they are recorded only into an audit trail, so read
them with `audit` as `edit-only` above describes. Other limits: a hard link
already inside a granted region to a file outside it reads or writes that
file; on Linux an excluded path that is a hard link to an admitted file runs;
the kernel sees no argv; Windows has no kernel exec layer.

## Enforcement

ral checks executable authority before spawning on every platform. Filesystem,
network and GPU restrictions are also projected into the platform sandbox:
Seatbelt on macOS, bubblewrap with seccomp on Linux, and on Windows 11 its
sandbox by path, which cannot withhold the GPU. That needs Windows 11 24H2 with
the updates of August 2026; Windows Server has none, and there a confined launch
is refused (SPEC §32.2).

This is defence in depth for a development tool, not a claim that exarch is a
hardened jail.

One deny does not reach the Linux sandbox layer: a path that does not exist
when the session starts, under a prefix the profile makes writable. bubblewrap
can only deny a path by mounting over it, and mounting over a name that is not
there would have it create that name in your own tree first. ral's own checks
still refuse the path; a command spawned under the grant can create it. Denying
a file that already exists, or one under a read-only prefix, is enforced by
both layers, as it is on macOS either way.

## Where the built-ins live

The six profiles are ral programs embedded into the exarch binary:

```text
exarch/data/dangerous.exarch.ral
exarch/data/reasonable.exarch.ral
exarch/data/edit-only.exarch.ral
exarch/data/read-only.exarch.ral
exarch/data/minimal.exarch.ral
exarch/data/confined.exarch.ral
```

Custom profiles do not need to live in a special directory. Pass a ral file to
`--extend` or `--restrict`.
