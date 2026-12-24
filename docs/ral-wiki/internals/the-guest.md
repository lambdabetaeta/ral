---
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [Fleet, Serial, Request::Reap, Request::Halt, Cgroup::finish, ENGINE_CGROUP, FROZEN_BUDGET, GuestJail, Domain::finish, landlock_scopes, guest_trampolined, Identity, enter_layer, PLAN]
---

# The guest: PID 1, sessions and the jail

**Inside the synod guest, `ral-guest` is PID 1: it runs one engine per session in its own cgroup, jails every command in a budgeted leaf, and reaps and reports what outlives a command.** The machine around it is [[design/guest-machine|guest-machine]]; the files are in [[map/vm|vm]].

## From boot to supervision

- `main` refuses to run unless it is PID 1, before any side effect; `assemble` then builds the root and `init::serve` supervises, in one process with no exec between.
- Assembly loads kernel modules to a fixpoint, probes the rootfs and session disks as a pair (virtio-blk, else SCSI), formats the session disk with ext4, mounts the rootfs read-only as the lower layer of an overlay whose upper layer is the session disk, installs the engine and switches root.
- `serve` blocks the signals it waits on before any thread exists, then in order: `/proc`, the kernel command line (`Boot::read`), the clock from the host's epoch, filesystems, scratch, cgroups, the read-only `/work`, the sysctls, the Landlock ABI check, the folder-request listener (`MOUNTS`), the init-request listener (`ports::INIT`), the control dial (`CONTROL`), the network, the factory listener (`FACTORY`), engine 0 (`Serial(0)`), and the `ral-engine-factory`, `ral-mounts` and `ral-init` threads.
- `ral-guest` supervises perpetually (`attend`): engine 0 is enlisted like any other session before the accept threads start, and its exit buries `session-0` without halting PID 1 ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]). The machine powers off only on an explicit one-way `Request::Halt` on `ports::INIT`, a stop signal (such as net-wire loss calling `reap::fail`), or a terminal `InDoubt` maintenance fault. Every listener (`FACTORY`, `MOUNTS`, `INIT`) admits only the host (`accept_from_host`), and its thread parks once its loop ends, so the port stays bound until power-off and no guest process can claim it.

## The cgroup tree

- `/sys/fs/cgroup/ral-exec` holds commands; `ENGINE_CGROUP` (`/sys/fs/cgroup/ral-engine`) holds engines beside it, so folder maintenance can freeze engines alone.
- Init delegates `+memory +pids +cpu` at the root, into `ral-exec`, and into each session it makes, so no leaf exists without the controllers that cap it; a failed delegation fails the boot.
- Below `ral-exec`: one `session-<n>` per engine, each holding `exec-<k>` leaves, and one `detached` leaf shared by every `detach`ed command.
- An engine joins `ENGINE_CGROUP` first thing in its pre-exec, through a `cgroup.procs` descriptor opened before the fork; a failed join fails the spawn.

## Sessions

One engine is one session ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

- `Fleet` mints a monotonic `Serial` (`Serial(0)` on `CONTROL`, `Serial(1..)` on `FACTORY`), makes `session-<n>` with `Cgroup::make`, writes the 8-byte little-endian `Serial::write_prologue` onto the wire with a bounded send timeout *before* spawning the engine (which inherits the socket on fd 3 and `session-<n>`'s path as its one argument), and drops its copy of the wire. The engine holds the directory open as a `Session` and names its leaves `exec-<k>` from an in-memory counter, so no name derives from a pid.
- While folder maintenance holds `ENGINE_CGROUP` frozen, `Fleet` marks itself `frozen` and `admit` waits on the fleet `Condvar` until thaw or fleet close, so `engine::spawn` never blocks in `pre_exec` joining a frozen `ENGINE_CGROUP` while holding the fleet mutex. Only a successful thaw clears `frozen` and wakes `admit`. If the prologue or the spawn fails before a child exists, `admit` finishes `session-<n>` outside the lock, keeping the serial `dying` meanwhile, since the host may already hold it and its reap must wait out the burial; a remnant is recorded in `failed`.
- The engine's pidfd is opened at admission under the lock while the engine is unreaped; if `pidfd_open` fails, the engine is killed and its session waits in `unwitnessed` until `attend` reaps the pid and buries it. Admission closes atomically with the shutdown snapshot, so no engine is born after halt begins.
- Retired serials take `O(1)` memory: any `serial < next` absent from `live`, `dying` and `failed` retired cleanly.
- On every reaped engine death — spontaneous or requested — `Fleet::reaped` immediately sends `SIGKILL` to the engine's process group via `pidfd_send_signal` (`PIDFD_SIGNAL_PROCESS_GROUP`), sweeping any descendant forked before joining `session-<n>`, moves `serial` into `dying`, and releases the fleet lock before `attend` spawns a `ral-bury-<n>` thread per dead session to run `session.finish(SESSION_GRACE)` concurrently: kill, re-kill on every populated reading until `populated 0`, remove child cgroups deepest first and the session within `SESSION_GRACE` (2 s), record any bounded remnant failure in `failed`, and wake `Condvar` waiters.
- Over host-only `ports::INIT`, `Request::Reap(serial)` answers `NotReaped::Unknown` for `serial >= next`, sends `SIGKILL` to the engine's process group via `pidfd` and kills `session-<n>` if still `live`, and waits on the fleet `Condvar` up to `REAP_PATIENCE` (5 s) for `serial` to leave `live` and `dying`: `Answer::Reaped` if it did cleanly, `NotReaped::Remnants` if its burial failed, `NotReaped::TimedOut` if it did not or the fleet closed first. Each connection is served on its own thread. `Request::Halt` is one-way (sending no answer frame) and sends `SIGTERM` to PID 1, waking `attend` into `halt`.
- Halt closes the fleet (waking any frozen `admit` or `Reap` waiters), thaws `ral-engine`, sends TERM to each engine's process group through its pidfd, waits up to five seconds, sends KILL, `cgroup.kill`s `ral-exec` (`detached` included) and `ral-engine`, syncs, and powers off.

## The jail

**Every command enters the jail, the engine's own installs included. A projected command enters a further kernel layer below it for restricted exec or pathname socket resolution.** The jail does not create per-grant mounts ([[internals/capability-enforcement|capability-enforcement]]).

- **A budgeted leaf.** `Session::admit` makes `exec-<k>` with `mkdirat` on the held session directory, and `JailLimits` writes `memory.max` (6 GiB), `pids.max` (1024) and `cpu.max` (400%) into it. The budget is per command; the `detached` leaf carries one budget for all survivors together. A budget that cannot be written abandons the leaf and refuses the launch: no command runs uncapped.
- **Entry, in the child before exec.** Join the leaf's `cgroup.procs`; under ``net: `offline`` unshare the network namespace and raise loopback; drop supplementary groups; set gid then uid to those of its `Identity` (`GUEST_ID`; 0 for an install); set `NO_NEW_PRIVS`; enter a Landlock domain scoped to signals and abstract Unix sockets; mark inherited descriptors close-on-exec if starting the program directly; install seccomp. Each failed step refuses the launch. Signals and abstract Unix sockets cannot reach outside the command's domain. For a script's command the jail handles only `REFER` and grants it on `/` so that Landlock does not deny ordinary cross-directory rename or hard link.
- **A projection is entered by the trampoline.** The jail leaves descriptor handling to this launcher. It enters any ruleset built from the typed projection, without rendering filesystem names, and sweeps inherited descriptors before starting the program ([[internals/confined-launch|confined-launch]]). The projected layer grants `REFER` independently of the jail and adds no scopes ([[decisions/260906_landlock-exec-layer|Landlock exec layer]]).
- **An install is root in the same jail** ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]). No projection is laid on it. Its layer also handles writing, truncating, making and removing, admitted beneath `PACKAGE_PLACES` alone (`/usr`, `/etc`, `/var`, `/opt`, `/srv`, `/boot`, `/root`, `/home`, `/run`, `/tmp`; on `/dev/null` the first two), and `MAKE_CHAR` and `MAKE_BLOCK`, admitted nowhere. Landlock has no right for mode, ownership or times, and none for what is no file: root's scripts may chmod or chown anywhere, shared folders included, and keep every capability that seccomp leaves of use (the clock, the host's name, routes).
- **Kernel settings, fatal if absent.** The guest refuses to boot without Landlock ABI 6 or later. Before any engine runs, `user.max_user_namespaces` is 0 and `kernel.yama.ptrace_scope` is 3, so commands sharing a uid cannot attach to one another or read one another's memory. The four `fs.protected_*` guards are on, so that root follows no link and creates over no file or FIFO that a command planted directly in `/tmp` or another sticky directory; a directory that a command made there is not guarded; the engine creates with `O_EXCL` and walks links itself. `kernel.modules_disabled` is 1, since an installed package may bring modules for the running kernel. Other accessible `/proc` entries remain visible.
- **A closed environment.** An engine gets only `HOME`, `PATH`, `TMPDIR`, `LANG`, `TERM=dumb`, and the proxy variables when the machine has a network ([[design/egress|egress]]). A command's file perimeter is the machine's mounts and Unix modes; its destination gate is the host's.

## What outlives a command

A command's domain is its leaf, and only that command may kill it ([[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

- When the command's own process ends and no cause is in force, an empty leaf is removed and a populated one adopted: the held directory moves to the session's ledger of remnants, and its processes stay where they are. Adoptions are reported on the next run's stderr, naming at most three processes.
- A cause in force (stop, wall, cancel, teardown) kills the leaf, and an install's leaf is killed however it ends, since what it left would be root's: `Domain::finish` kills and re-kills on each populated reading until `populated 0` within `TEARDOWN_GRACE` (500 ms), then `Domain::release` removes it with one checked `unlinkat`. A leaf still populated at the grace is reported with its pids and kept as unkilled.
- A leaf is removed only once seen empty, with no retry; a failed removal or a kill that did not take is a session notice, and the session's end collects the leaf. A domain's `Drop` requests `cgroup.kill` as an emergency and certifies nothing.
- Folder maintenance freezes `ral-engine` and may stop every command under `ral-exec`; it is bounded by `FROZEN_BUDGET` (10 s), checked once after the frozen flush and before the unmount ([[internals/a-folder-change|a-folder-change]]).
- `detach` outside a domain joins `detached` and outlives its session; inside a domain it is refused, naming the domain.

Pinned by `a_real_leaf_is_killed_until_empty_then_removed` and `a_leaf_populated_past_the_grace_has_outlived_it` (`core/src/process/domain/tests.rs`), and `an_engines_end_kills_its_session_and_spares_its_siblings`, `pidfd_group_sweep_kills_descendants`, `admit_waits_out_maintenance_freezes_without_holding_the_lock` and `admission_closes_with_the_snapshot` (`ral-guest/src/init/fleet.rs`). The cgroup tests skip where cgroup2 is not delegated.
