# `grant`

**`grant` attenuates its body's dynamic authority by meet over independent subjects, a denial wins, and nothing amplifies it.** `grant [allow: [...], deny: [...]] { body }` narrows the files, programs, network and other powers available to `body` and everything it calls. `allow` is complete about each subject that it names and silent about the others; `deny` only ever takes away. Authority is a dynamic context in the sense of [[design/scoping|scoping]]: like cwd and handlers it is scoped dynamically, and it nests by its own algebra, the meet.

- A subject that `allow` does not name stays as the caller has it; one that it names is narrowed to the list.
- Nested grants compose by meet: the files and the programs are each a table of scoped rules denoting Belnap evidence, met pointwise ([[design/authority-tables|authority-tables]], [[related/access-control-algebra|access-control-algebra]]).
- A pushed layer permits nothing the stack did not ([[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]), and no allowance reopens an exclusion ([[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).

## The subjects

Both sides take the same keys: `read`, `write`, `run`, `net`, `gpu`, `editor`, `shell`, `env`. Leaving a subject out of `allow` is the meet identity `t`, never an implicit denial; a key that is present names its subject, with an empty list too. Each list of `allow` takes `` `any `` but `env`: a variable may be a secret, so it is held back until it is named.

- **The files are one subject**, `read` and `write` together, lists of places. So ``allow: [read: [`cwd .]]`` writes nothing: were `write` its own subject, it would leave writing everywhere, and so, since writing reads, reading everywhere.
- **The programs**, `run`: a list of targets (`` `name git ``, `` `bundled ``, a place, `` `dir ... ``), judged on the program, never its arguments. They are apart from the files, or a grant about files would stop every program.
- **`net`** and **`gpu`** hold `` `any `` or nothing. ral dispatches no network or GPU operation, so for programs each is the OS sandbox's alone ([[design/sandbox-limits|sandbox-limits]] for where a platform cannot hold it).
- **`net`** may also name, in `allow`, single MCP servers (``[`mcp 'https://…']``), which `` `any `` contains. The host makes that call itself and asks the shell first; programs stay offline. In `deny` no server is named, since a program would reach it all the same.
- **`editor`**: verbs `read`, `write`, `tui`. **`shell`**: verbs `chdir`, `detach`. `chdir` gates `cd`; `within [dir: …]` is judged as a read alone. `detach` decides whether a process the session stops owning may be born at all, and reaches no OS profile. A grant that does not name it permits it, as with every other subject; were `detach` to need naming, it would be the one subject on which silence refuses.
- **`env`**: names of the variables that ral was started with (SPEC §12.6a). The common set is support, as the dynamic linker is for files: every grant gives it and no `deny` takes it, since ral needs it. What a script sets itself is not judged, or `within [env: …]` inside a grant would be hidden from the program that it is set for.

**What is allowed is closed under what it needs, what is denied under what needs it.** Writing and running need reading. So `allow: [write: …]` lets its places be read, and `deny: [read: …]` also stops writing and running there; `deny: [write: …]` stops writing alone, and `deny: [run: …]` running alone.

**`` `any `` holds every subject of its list and names no place.** It is what a subject left out of `allow` is filled with. In `deny` it is refused for files and programs, as the root is: `allow: [read: []]` and `allow: [run: []]` say that.

Restricting one subject restricts no other: ``grant [allow: [read: [...]]] { … }`` leaves the network open, and a grant that means to confine it says ``deny: [net: [`any]]`` itself. A layer is *restrictive* exactly where some subject does not denote `t`, so one that runs every program and denies none activates no launch hardening.

## Roles

**Authority is a ceiling, extended once, then only restricted.** The ceiling is a base extended by what the host was given (exarch's config files and `--extend`), or two such side by side, of which only what both allow is allowed; every later layer restricts, and inside ral there is no extension. The two roles are two types ([[design/authority-tables|authority-tables]] §Extension).

- exarch's starting grant says `env: []`, so silence about `env` is never every variable there: an extension names what is given, and a base or helper profile takes away files and programs, not the named variables. A grant is told to the model, so the file of an extension or restriction sees the common set alone.

- An extension never removes authority; only an exclusion does ([[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]]). `--base dangerous --extend git.exarch.ral` is every request less the file's exclusions, not "only `git`".

## What `grant` governs

- **The body evaluates in process.** ral's own filesystem effects are judged on the object each path reaches ([[invariants/grants-judge-objects|grants-judge-objects]]); a child the body spawns, a bundled tool included, is confined by the projection ([[design/two-enforcers|two-enforcers]]).
- **A detached survivor is confined for life** by the projection of the frame that started it: no later frame can name the process to widen it.
- **Running and writing read** ([[invariants/what-a-layer-lets-write-it-lets-read|what-a-layer-lets-write-it-lets-read]]). A bundled tool reads ral's binary, so denying it for reading refuses every bundled tool and denying it for running leaves them alone ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]).
- **Every subject gates authority; none gates recording.** With a trail open every denial is recorded and no admitted request is, so no inner grant hides from its caller's trail a denial the caller's authority produced ([[design/audit|audit]]).
- **Process view.** No subject names it. On Linux a confined child sees and signals only the envelope's processes wherever the host can build a pid namespace ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]).
- A write that covers a Unix socket admits connecting to it, if no grant around it shuts them ([[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]).
- exarch's sandbox is this boundary: each agent runs under a profile's layers on the same stack ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]], [[design/exarch-architecture|exarch-architecture]]).
- What no enforcer holds is listed once, in [[design/sandbox-limits|sandbox-limits]].

## Syntax and values

- **The keys are syntax.** `grant` writes its two sides and their keys in brackets of its own, as `case` writes its arms. A misspelled key is refused before the program runs, and so are a bound bundle (`grant $o { … }`, `grant [allow: $t]`), a spread and a repeated key, since each hides which subjects are named. `[]` is the empty grant.
- **The values are typed data**: places and targets are tagged variants (`` `cwd src ``, `` `name git ``, `` `dir `system ``) and ordinary terms, so ``grant [allow: [read: $paths]]`` is a grant and a misspelled tag fails statically, naming the tags on offer ([[decisions/261012_grant-surface-is-typed|grant-surface-is-typed]]).
- **Every list is a set.** Repeats are idempotent; extension joins every list.
- A `.ral` profile writes `grant`'s options at its tail, `()` for no restriction; profile and inline form are read by one parser and resolved by one freeze, the freeze a host's own grants go through ([[design/capability-freeze|capability-freeze]]).
- **One outward form**: a layer prints as its grant value on one line ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]). A side that says nothing is left out; an empty list is printed, since it names its subject.

## Selectors

**A selector names a set of directories the host chooses; it is valid only under `dir` in a `run` list, and the table of selectors is one file.** The names are `path` (the absolute entries of `$PATH`), `system`, and one per package manager (`cargo`, `rustup`, `go`, `nvm`, `homebrew`, …). A selector is not a place because its expansion has no containment guard: a write grant on one would plant programs where the user's own shell looks.

- **A location is overrides, then defaults.** An override is a host environment variable with an optional subpath (`$CARGO_HOME/bin`), tried in order. The first usable one, non-empty and absolute under the host's rules, is all the location has; an empty or relative value is skipped, as `path` skips a relative entry. With no usable override every default is chosen. A default is anchored at an absolute path, the home, or an XDG config, data or cache base ([[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]]). A default under an unbound home is absent, and one not absolute under the host's rules belongs to the other platform and is skipped, so no row carries a platform mark and one profile loads on both.
- **Choose, then keep what exists.** An override that chose a missing directory yields nothing and does not fall back: the environment said where the manager is, and falling back would grant a directory it disowned. An absent manager allows nothing, never an error. In `deny` a chosen directory counts though it is not there, since it may yet be made. Of `GOPATH`, a list, only the first entry counts.
- **A malformed choice is an error.** A directory absolute to the OS that `` `absolute `` would refuse (a malformed or mixed-separator head) is a freeze error naming the variable or default, the selector and the reason; a skip would hide the broken variable.
- **Overrides come from the anchor's environment** (the shell's overlay, then the host's), never from a tool's own configuration (cargo's `install.root`, an `.npmrc` `prefix`; who relies on those writes `` `dir `absolute ``). exarch freezes its profiles against an empty overlay, so its redirect of `CARGO_HOME` and `GOPATH` into the session scratch moves no profile grant.
- **A location names what runs and holds no secret.** Running reads, so where a root also holds credentials the location is the narrowest subtree that holds what runs: `cargo` runs `bin`, not `credentials.toml`. `~/.dotnet` is the exception, since its runnable parts include a file; .NET keeps private keys under `~/.dotnet/corefx`, which `reasonable` excludes.
- **No selected directory names the world.** A filesystem root, the home or an ancestor of it is a decode refusal for `path` entries, defaults and overrides alike ([[design/capability-freeze|capability-freeze]]). The check is on the directory, not its base, so `GOPATH=~` chooses `~/bin` and is fine.
- **`system` is the platform's own tool roots and holds no Homebrew.** `` `dir `homebrew `` is `HOMEBREW_PREFIX` when usable, else `/opt/homebrew` or `/home/linuxbrew/.linuxbrew` where they exist; Intel macOS's `/usr/local` is reached only through `HOMEBREW_PREFIX`, since that prefix is shared with everything else. The root is the whole prefix, so a formula's `bin` link and the `Cellar` file it resolves to are both admitted.
- **`system` is every folder a distribution installs into**: `/bin`, `/sbin` and `/usr/{bin,sbin,lib,lib32,lib64,libx32,libexec,share,games}`, never `/usr/local`, which is the administrator's. The names are the file hierarchy's, so no package adds one, and it cannot matter in which folder of its own a package keeps a program that `/usr/bin` links to.
- **What `system` alone admits of `/usr/lib`, `/usr/lib64` and `/usr/share` is not searched for vetoed names on Linux.** Reading them would add some 270 ms to each launch under a vetoed name. ral's guard refuses the name there all the same; a child is refused it only in the folders `system` names within (`git-core`, `gcc`, `cargo/bin`). A grant that names such a folder, or one that holds it, asks for the search, for every grant nested with it too: the allowance remembers that `system` made it, and is written back as `` `dir `system `` until a meet with a grant that names the folder writes it by name ([[internals/exec-judgment|exec-judgment]]).
- **Four rows are also system reads.** `homebrew`, `macports`, `nix` and `pkgsrc` are system-wide, world-readable prefixes outside any home, of the standing of `/usr`, and a program from one maps its libraries from its prefix wherever its admission came from. They join the platform's listed system reads as the floor of every restricted read. No home-based row is one: a home tree is the user's, so reading it must be granted. Of what these rows choose, a directory naming the world or lying in the home is dropped, a malformed one or one whose walk fails prevents boot, and what exists is kept, a file included (Linux lists `/etc/passwd`). The platform's own list yields to the home in the same way, so a home inside `/usr` hides `/usr`; not to a home of `/`, inside which everything lies and no program could start.

## See also

[[design/exec|exec]], [[design/control-operators|control-operators]], [[related/system-c|system-c]] (the type-based pole of this calculus), [[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]], [[internals/capability-enforcement|capability-enforcement]], SPEC §12.
