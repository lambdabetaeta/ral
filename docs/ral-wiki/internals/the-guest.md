---
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [Fleet, Cgroup, Cgroup::finish, SESSION_GRACE, ENGINE_CGROUP, FROZEN_BUDGET, JailLimits, GuestJail, Session, Domain::finish, Domain::release, session_cgroup]
---

# The guest: PID 1, sessions and the jail

**Inside the synod guest, `ral-guest` is PID 1: it runs one engine per session in its own cgroup, jails every command in a budgeted leaf, and reaps and reports what outlives a command.** The machine around it is [[design/guest-machine|guest-machine]]; the files are in [[map/vm|vm]].

## From boot to supervision

- `main` refuses to run unless it is PID 1, before any side effect; `assemble` then builds the root and `init::serve` supervises, in one process with no exec between.
- Assembly loads kernel modules to a fixpoint, probes the rootfs and session disks as a pair (virtio-blk, else SCSI), formats the session disk with ext4, mounts the rootfs read-only as the lower layer of an overlay whose upper layer is the session disk, installs the engine and switches root.
- `serve` blocks the signals it waits on before any thread exists, then in order: `/proc`, the kernel command line (`Boot::read`), the clock from the host's epoch, filesystems, scratch, cgroups, the read-only `/work`, the sysctls, the folder-request listener, the control dial, the network, the factory listener, the root engine, and the `ral-mounts` thread.
- The root engine is session 0 and is never restarted, since its memory held the host's session state; its exit, clean or not, powers the machine off.

## The cgroup tree

- `/sys/fs/cgroup/ral-exec` holds commands; `ENGINE_CGROUP` (`/sys/fs/cgroup/ral-engine`) holds engines beside it, so folder maintenance can freeze engines alone.
- Init delegates `+memory +pids +cpu` at the root, into `ral-exec`, and into each session it makes, so no leaf exists without the controllers that cap it; a failed delegation fails the boot.
- Below `ral-exec`: one `session-<n>` per engine, each holding `exec-<k>` leaves, and one `detached` leaf shared by every `detach`ed command.
- An engine joins `ENGINE_CGROUP` first thing in its pre-exec, through a `cgroup.procs` descriptor opened before the fork; a failed join fails the spawn.

## Sessions

One engine is one session ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

- `Fleet` numbers sessions from a counter that never repeats, makes `session-<n>` with `Cgroup::make` before the spawn, and passes its path as the engine's one argument. The engine holds it open as a `Session` and names its leaves `exec-<k>` from an in-memory counter, so no name derives from a pid.
- The engine's pidfd is opened at admission, under the lock that serialises reaping, while the engine is unreaped; an engine whose pidfd cannot be opened is killed and refused. Admission closes atomically with the shutdown snapshot, so no engine is born after halt begins.
- The host dials the factory port for each further engine; a peer that is not the host is refused.
- When an engine is reaped, `attend` removes its record under the lock and `end` finishes its session after releasing it: kill, re-kill on every populated reading until `populated 0`, then remove the cgroups below, deepest first, and the session, within `SESSION_GRACE` (2 s). A failure names the remaining pids on the console and leaves the directory to halt.
- Halt closes the fleet, thaws `ral-engine`, sends TERM to each engine's process group through its pidfd, waits up to five seconds, sends KILL, `cgroup.kill`s `ral-exec` (`detached` included) and `ral-engine`, syncs, and powers off.

## The jail

Every command an engine launches is jailed. The guest has no per-grant kernel projection: user namespaces are off and bwrap cannot nest, so the grant is judged in process ([[internals/capability-enforcement|capability-enforcement]]).

- **A budgeted leaf.** `Session::admit` makes `exec-<k>` with `mkdirat` on the held session directory, and `JailLimits` writes `memory.max` (6 GiB), `pids.max` (1024) and `cpu.max` (400%) into it. The budget is per command; the `detached` leaf carries one budget for all survivors together. A budget that cannot be written abandons the leaf and refuses the launch: no command runs uncapped.
- **Entry, in the child before exec.** Join the leaf's `cgroup.procs`; under ``net: `offline`` unshare the network namespace and raise loopback; drop supplementary groups; set gid then uid to `GUEST_ID`; set `NO_NEW_PRIVS`; mark descriptors; install the seccomp deny-set. Each step has a named failure that refuses the launch.
- **Kernel settings, fatal if absent.** `user.max_user_namespaces` is 0 and `kernel.yama.ptrace_scope` is 3 before any engine runs, so no command may attach to another or read its memory although all share one uid. One command can still signal another and read its world-readable `/proc` entries.
- **A closed environment.** An engine gets only `HOME`, `PATH`, `TMPDIR`, `LANG`, `TERM=dumb`, and the proxy variables when the machine has a network ([[design/egress|egress]]). A command's file perimeter is the machine's mounts and Unix modes; its destination gate is the host's.

## What outlives a command

A command's domain is its leaf, and only that command may kill it ([[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

- When the command's own process ends and no cause is in force, an empty leaf is removed and a populated one adopted: the held directory moves to the session's ledger of remnants, and its processes stay where they are. Adoptions are reported on the next run's stderr, naming at most three processes.
- A cause in force (stop, wall, cancel, teardown) kills the leaf: `Domain::finish` kills and re-kills on each populated reading until `populated 0` within `TEARDOWN_GRACE` (500 ms), then `Domain::release` removes it with one checked `unlinkat`. A leaf still populated at the grace is reported with its pids and kept as unkilled.
- A leaf is removed only once seen empty, with no retry; a failed removal or a kill that did not take is a session notice, and the session's end collects the leaf. A domain's `Drop` requests `cgroup.kill` as an emergency and certifies nothing.
- Folder maintenance freezes `ral-engine` and may stop every command under `ral-exec`; it is bounded by `FROZEN_BUDGET` (10 s), checked once after the frozen flush and before the unmount ([[internals/a-folder-change|a-folder-change]]).
- `detach` outside a domain joins `detached` and outlives its session; inside a domain it is refused, naming the domain.

Pinned by `a_real_leaf_is_killed_until_empty_then_removed` and `a_leaf_populated_past_the_grace_has_outlived_it` (`core/src/process/domain/tests.rs`), and `an_engines_end_kills_its_session_and_spares_its_siblings` and `admission_closes_with_the_snapshot` (`ral-guest/src/init/fleet.rs`). The cgroup tests skip where cgroup2 is not delegated.
