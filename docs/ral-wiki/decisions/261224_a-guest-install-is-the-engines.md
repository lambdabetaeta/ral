---
status: active
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [GUEST_ARGV_BUILTINS, Identity, PACKAGE_PLACES, enter_layer, Domain::identity, PLAN, vm_ceiling]
---

# A guest install is the engine's

**Inside the guest `apt install NAME…` is a handler of the engine, which installs Ubuntu's packages as root by name alone; no command of a script gains a privilege, and the office machine keeps no list of programs.**

## Context

- Every guest command runs as one unprivileged user, so nothing that needs root could be added to an image, however ordinary.
- The office ceiling named the programs that may run. Its reasons were a policy that a person can read and a wire that trips when an agent wanders. It was no boundary: Python was on it.

## Decision

- **The engine acts, and the package's name is all it takes.** `apt` and `apt-get` are argv builtins of an engine with a guest session, and of no other. A word is a package name by Debian's grammar or the whole command is refused, so no option, version, path, archive or pattern is ever root's to read. `update` has nothing to do, for the index is the image's; every other verb goes to the program, as the guest's user.
- **An install asks to run, and for nothing else but the network.** The grants must admit the file typed, dpkg and apt-get, each by its path and never by a search of the script's `PATH`; ``deny: [net: [`any]]`` refuses. To forbid installing, deny `apt-get`, as exarch's read-only profile does.
  - A package's own scripts are exempt. The agent shapes nothing in them, and one stopped halfway leaves broken the database that every engine shares.
  - The files are asked whether the three may be read, as for any program, and not about what the install writes. The install is the engine's act, and a grant would have to name `/usr`. So a helper narrowed by its files alone can still change the machine for its siblings.
- **Root keeps the jail.** The leaf, its budgets, `NO_NEW_PRIVS`, the signal scope and seccomp are every command's. Root's Landlock layer also bounds what it writes, makes and removes to the places of packages and admits no device node, so a maintainer script changes no file of `/proc` or `/sys`, no cgroup, no disk, and no file's contents or name in a shared folder ([[internals/the-guest|the-guest]]). It bounds files alone. Mode and ownership stay open everywhere, and root keeps its capabilities: a script may set the clock, the host's name or a route, which harm this machine alone.
- **Nothing the agent holds shapes what root runs.** The environment, the directory and the input are fixed; the home is `/root`, not the one that commands may write. Directly in the shared `/tmp` the kernel refuses planted links, files and FIFOs; it does not in a directory that a command made there, so a script that wrote into a guessed one would be led astray, though never out of the places of packages.
- **Nothing of root's outlives the install.** Its leaf is killed when it ends, however it ends, and no package starts a service.
- **The next install repairs an interrupted one:** it first has dpkg finish what was left half done. A package whose own script fails is tried again each time, and stays half-configured while it fails.
- **The ceiling names no program.** The machine, its folders, the unprivileged user, the jail and the network gate are the bounds. A `grant` that restricts `run` narrows as before. On the host, where there is no machine, the list stands.

## Rejected

- **`sudo` for apt:** one `-o` with a hook, or a package made at home, is full root.
- **Filtering apt's options:** a list of the bad ones is never complete.
- **A ral handler over a hidden builtin:** two names for one act, and the check apart from it.
- **A setuid helper:** `NO_NEW_PRIVS` forbids it, rightly.
- **Root without the bound on writes:** some packages' scripts set `kernel.core_pattern`, and the kernel then starts root's program outside every leaf whenever a command crashes.

## Consequences

- The audit trail shows one `sh` where an agent chooses to write bash. The prompt steers to ral instead.
- The index is the release's, frozen in the image: names stay exact, and there are no security updates.
- An installed package lasts as long as the machine.

## Where

- `core/src/shell/exec/command/apt.rs`; `core/src/shell/boot.rs`: `boot_runtime`.
- `core/src/process/jail.rs`: `Identity`; `core/src/process/jail/linux.rs`: `PACKAGE_PLACES`, `enter_layer`; `core/src/shell/exec/pipeline/collect.rs`: `disposed`.
- `ral-guest/src/sysctl.rs`: `PLAN`; `synod/src/grant.rs`: `vm_ceiling`; `vm-image/build-rootfs.sh`.
