---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [SandboxFeatures, bwrap_argv, Ownership, cgroup_tree, LINUX_LISTED, PIDFD_SIGNAL_PROCESS_GROUP]
---

# The envelope is a process namespace

**A grant's envelope confines process identity and lifetime as well as the filesystem and network, on every projection, wherever the host can build the namespaces.**

## Context

- Under ``grant [allow: [read: [`cwd .]]]`` a child could read every host process's `cmdline` and `environ`, `kill` every same-uid process and attach any same-uid shared-memory segment. **Process identity is authority**; a grant that withholds `~/.aws` and hands over `ps -ef` is not the mechanism it claims to be ([[design/two-enforcers|two-enforcers]]).
- bwrap never runs the payload in place: its monitor clones a process that `setsid`s (`--new-session`) and, as the pid namespace's init, forks the payload, whose pid is the group of everything inside. Signalling the monitor kills it and the payload by `PDEATHSIG`, with no grace: Ctrl-C would hard-kill a confined command and no `trap` would run.

## Decision

- **Namespaces on every launch, keyed on nothing in the grant:** `--unshare-ipc --unshare-uts` always; `--unshare-pid` iff the host can mount a fresh procfs and `--unshare-cgroup` iff the kernel builds the namespace, each probed until it has answered (`SandboxFeatures`). `--proc /proc` follows bwrap's rule, a fresh table with the namespace and the host's without, so `/proc/self` is always the payload's own.
- **A pseudo-filesystem inside the envelope describes the envelope; one that cannot is a host bind like any other.** A bound `/sys` lists the host's interfaces even under `--unshare-net` and names the machine, and bwrap has no sysfs op, so the platform base narrows `/sys` as it narrows `/etc` to what sizes a program (CPU topology, transparent hugepages); a grant wanting more reads `/sys` by name. This does not depend on `net`, since the identifiers leak under `net: true` too. `Unrestricted` is the host's filesystem and keeps its `/sys`.
- **`/sys/fs/cgroup` is the tree the payload's own `/proc/self/cgroup` names.** Under the cgroup namespace that file reads `0::/`, so runtimes that size themselves from it (Rust's `available_parallelism`, the JVM, Go) would read the unlimited root; the tree is re-rooted on ral's own cgroup, as a fresh cgroup2 mount inside the namespace would show. Without the namespace the host's tree is bound as it is; cgroup v1 binds nothing.
- **Teardown addresses the payload's group, never the monitor.** A kept payload's trampoline hands over a pidfd on its own group before the program starts, and every signal goes to the group through it with `PIDFD_SIGNAL_PROCESS_GROUP`, so a kept confined launch needs Linux 6.9. A namespace init drops every outside signal but `SIGKILL` and `SIGSTOP`, so the grace signal reaches the payload, and the final `SIGKILL` ends the init and the namespace. An enveloped launch is always a new group leader and never gets the foreground ([[decisions/260905_one-delivery-path|one-delivery-path]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).
- **The payload's ending is the trampoline's report**, not bwrap's folded `128 + n` ([[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]]).
- **`Ownership` decides death and the hand-over, nothing about what the envelope is.** A surrendered survivor keeps every namespace: its init outlives the session, the receipt's `pid` names the envelope, and from inside any later grant it is invisible: the frame that cannot name it to widen it cannot name it to kill it ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]). A kept payload's orphans die with the envelope; without a pid namespace ral kills the payload's group as the command ends, which misses an orphan that moved to another group ([[design/sandbox-limits|sandbox-limits]]).
- **A host that cannot build a namespace is not refused.** A grant promises what it names (files, programs, the network), and nothing in it names process reach. Container runtimes that mask `/proc` leave locked mounts a fresh procfs cannot cover in a user namespace; there the payload sees the container's table, and `docs/SPEC.md` §29.2 states the gap. Where `--dev` is refused, `/dev` is built by hand.
- **No envelope nests:** mount and user-namespace creation are refused inside by the seccomp deny-set ([[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]]).

## Rejected

- **Failing closed where a namespace cannot be built:** kills every confined launch in every rootless container for a property no grant asked for.
- **`--tmpfs /proc` as the fallback:** a different world, not a tighter one; `/proc/self` vanishes and runtimes reading `/proc/self/exe` break silently.
- **A process-reach axis on the projection:** it would exist only to be refused, and its in-process half is already total. A shared process view, when wanted, is a widening to add.
- **Dropping `--new-session`:** leaves the monitor in the signalled group and reopens `TIOCSTI` (CVE-2017-5226).
- **`SIG_IGN` before exec so the monitor survives the group signal:** the payload inherits it, `nohup` under every grant.
- **`--as-pid-1`:** the monitor remains, and a payload with the default disposition drops the grace signal.
- **One namespace per session (`--pidns`):** needs a session-lifetime init and a rule for which frames share it, which the lattice does not give; per-envelope is the meet-safe default.
- **`--unshare-all --share-net`:** defined by its manual as "currently equivalent with" a list; the argv should say what it means.
- **`--unshare-cgroup-try`:** the re-rooted tree is right exactly when the namespace exists, so the flag follows the probe.
- **`--tmpfs /sys/class/net`:** a symlink farm; the directories stay reachable under `/sys/devices`.
- **A trampoline that mounts sysfs inside:** mount authority in the payload undoes every deny mask.

## Consequences

- A confined interactive command has no controlling terminal: Ctrl-C reaches its pipeline's anchor, or ral where no terminal is lent, and ral sends the payload's group a `SIGINT`, but `open("/dev/tty")` fails and `SIGWINCH` never arrives.
- Rootless containers refuse the read-only rebind of their locked `/etc/hosts` and `/etc/resolv.conf`, so `Restricted` does not launch there.
- Under `grant [net: false]` alone the filesystem is the host's, `/sys/class/net` included: `net` governs sockets, not the filesystem's description of the host.

## Where

- `SandboxFeatures` (`core/src/authority/sandbox/linux/host.rs`) probes the namespaces; `bwrap_argv` (`core/src/authority/sandbox/linux.rs`) emits them; `cgroup_tree` (`core/src/authority/sandbox/linux/mount_plan.rs`) re-roots the cgroup tree.
- The `/sys` and `/etc` narrowing is `LINUX_LISTED` (`core/src/authority/grant/toolchains.rs`); pinned by `sys_is_narrowed_to_what_sizes_a_program_and_the_cgroup_tree_is_the_payloads` (`core/src/authority/sandbox/linux/tests/render.rs`).
- The group's pidfd: `core/src/process/group/pidfd.rs`.
- Spawning tests in `core/src/authority/sandbox/linux/tests/spawn.rs`: `a_confined_payload_gets_its_grace_signal_not_the_monitors`, `the_envelope_shows_a_payload_its_own_processes_and_cgroup`; `what_a_confined_command_left_in_its_group_ends_with_it` (`linux/tests/handshake.rs`); and `a_cancelled_confined_pipeline_stage_gets_its_grace_signal` (`ral/tests/integration/assurance/pipeline.rs`).
- See also [[design/grant|grant]], [[internals/linux-envelope|linux-envelope]], [[internals/capability-enforcement|capability-enforcement]], `docs/SPEC.md` §29.1–§29.4.
