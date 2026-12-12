---
status: active
generated_at_commit: 39934600
---

# The envelope is a process namespace

> Amended 2026-10-19 by [[decisions/261019_await-is-the-block-run-here|await-is-the-block-run-here]]: `service`
> is deleted, so `spawn` and `detach` are the verbs for outliving a command.

> Corrected 2026-10-23: `setsid` runs in the process bwrap clones, before it
> forks the payload, so `child-pid` names a group that exists only once
> that process has called `setsid`; the launch reads it no sooner
> ([[internals/linux-envelope|linux-envelope]]).

> Amended 2026-12-12: no launch passes `--info-fd` or reads `child-pid`, and
> no number signals the payload's group. A kept payload's trampoline opens a
> pidfd on its own group's leader and hands it over before the program
> starts; every ladder signals the group through it with
> `PIDFD_SIGNAL_PROCESS_GROUP`, so a kept confined launch needs Linux 6.9 and
> is refused below it
> ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]],
> [[internals/linux-envelope|linux-envelope]]). `Ownership` decides death
> (`--die-with-parent`) and whether the trampoline hands the group over.

**A grant's envelope confines process identity and lifetime, not only the
filesystem and network — on every projection, wherever the host can build the
namespace, and it says when it cannot.** What `grant` means for `ps`, `kill`,
orphans and `detach` changes accordingly — and so does what the filesystem
inside it says about the host.

## Why

- Under `grant [fs: [read: [$dir]]]` a child could read every host process's
  `cmdline` and `environ`, `kill` every same-uid process, and `shmat` any
  same-uid segment. A grant that withholds `~/.aws` and hands over `ps -ef` is
  not the mechanism it claims to be.
- Process identity is authority, and an envelope that leaves it ambient is a
  view that shows the whole room through one wall
  ([[design/two-enforcers|two-enforcers]]).

## The process model, corrected

bwrap never execs the payload in place: its monitor clones a namespace init,
and the init forks the payload. `--new-session`'s `setsid` runs in the payload,
so the payload's pid is the session and the group of everything inside. Every
ladder used to signal the *monitor*, which died and took the payload down by
`PDEATHSIG` with zero grace — Ctrl-C hard-killed a confined command, a `trap`
never ran.

## Decision

- **Namespaces on every launch**, keyed on nothing in the grant:
  `--unshare-ipc --unshare-uts` unconditionally, `--unshare-pid` iff the host
  can mount a fresh procfs and `--unshare-cgroup` iff the kernel builds the
  namespace (`HostEnvelope::private_pids`, `::private_cgroup`, probed once per
  process). `--proc /proc` on both projections; its meaning follows bwrap's own
  rule — a fresh table with the namespace, a bind of the host's without — so
  `/proc/self` is always the payload's own.
- **A pseudo-filesystem inside the envelope describes the envelope; one that
  cannot is a host bind like any other under `Restricted`, present only where
  something needs it.** sysfs is its *mounter's*: a bound `/sys` lists the
  host's interfaces under `--unshare-net` and names the machine (`class/dmi`,
  `bus`, `block`). bwrap has no sysfs op, so `default_ro_binds` narrows `/sys`
  as it narrows `/etc` — `devices/system/cpu`, `kernel/mm/transparent_hugepage`,
  what sizes a program — and a grant that wants the rest reads `/sys` by name.
  Not keyed on `net`: the identifiers leak under `net: true` too.
  `Unrestricted` *is* the host's filesystem and keeps the host's `/sys`.
- **`/sys/fs/cgroup` is the tree the payload's own `/proc/self/cgroup`
  names.** Under the cgroup namespace that file reads `0::/`, and a runtime
  joining it onto the host's tree — Rust's `available_parallelism`, the JVM,
  Go — reads the root's limits, which are none; so `render_cgroup` re-roots the
  tree on ral's own cgroup, on both projections, over the projection's binds:
  what a fresh cgroup2 mount inside the namespace would show, built from the
  op bwrap has. Without the namespace the host's tree is the true one and is
  bound as it is; cgroup v1 names no single tree and binds nothing.
- **The ladder addresses the payload's session, never the supervisor.** A
  `Kept` launch passes `--info-fd` and reads back `child-pid`; that pid is the
  group. `kill(-P, grace)` reaches the payload — a namespace init drops every
  signal from outside but `SIGKILL` and `SIGSTOP` — and `kill(-P, SIGKILL)`
  ends the init and with it the namespace. The monitor leads an inert group
  nobody signals. An enveloped launch is `NewLeader` whatever was asked, the
  foreground is never handed to it, and a confined pipeline stage's group is
  addressed beside the pipeline's
  ([[decisions/260905_one-delivery-path|one-delivery-path]]).
- **bwrap's `128 + n` is the payload's death by `n`**, attributed to the
  teardown that sent `n` exactly as a `Signaled(n)` is.
- **`Ownership` decides the two ties** — death (`--die-with-parent`) and
  address (`--info-fd`) — and nothing about what the envelope *is*. A
  `Surrendered` survivor keeps every namespace: its init outlives the session,
  so a daemon runs confined until it exits; the receipt's `pid` names the
  monitor, dead the moment a self-daemonizing program hands it back; the
  survivor's `getpid()` is namespace-local; from inside any later grant it is
  invisible — the frame that cannot name it to widen it cannot name it to kill
  it. A `Kept` payload's orphans die with the envelope: `spawn`, `service` and
  `detach` are the verbs for outliving a command.
- **A host that cannot build the namespace is not refused.** A grant
  promises what it names — `fs`, `net`, `exec` — and nothing in it names
  process reach; the namespace is an invariant of being under an envelope, like
  `--die-with-parent` and the seccomp blocklist, applied where the host allows.
  Container runtimes that mask `/proc` (crun, runc, Docker) leave locked mounts
  the kernel will not let a fresh procfs cover in a user namespace; there the
  payload sees the container's own table, and `--privileged` is the flag
  measured to lift it (`unmask=ALL` does not, on rootless podman); SPEC §12
  states the gap. Where `--dev` is refused, `/dev` is built by hand over the
  host's `/dev/pts`, likewise stated and not refused.
- **The datum is the host's, not the launch's.** One probed value per process,
  read where host facts are read; no mark per launch, since a constant carries
  no information.
- **Nothing on Linux enters a sandbox from inside.** `--sandbox-projection` is
  refused there as on Windows; a nested envelope is the one thing that must
  not happen.

## Rejected

- *Fail closed where the namespace cannot be built*: kills every confined
  launch in every rootless container for a property no grant asked for.
- *`--tmpfs /proc` as the fallback*: a different world, not a tighter one —
  `/proc/self` gone, every runtime that reads `/proc/self/exe` broken silently.
- *A process-reach axis on the projection*: it would exist only to have
  something to refuse, and its in-process half is already total. The day a
  *shared* process view is wanted, that is a widening to add.
- *Dropping `--new-session`*: leaves the monitor in the signalled group and
  reopens `TIOCSTI` (CVE-2017-5226).
- *`SIG_IGN` before exec, so the monitor survives the group signal*: inherited
  by the payload — the `nohup` disease under every grant.
- *`--as-pid-1`*: the monitor remains, and a payload with the default
  disposition silently drops the grace signal.
- *One namespace per session (`--pidns`)*: needs a session-lifetime init and
  an answer to which frames share a namespace, which the lattice does not
  give. Per-envelope is the meet-safe default; sharing is a later widening.
- *`--unshare-all --share-net`*: its manual defines it as "currently equivalent
  with …"; the argv should say what it means.
- *`--unshare-cgroup-try`*: the re-rooted tree is right exactly when the
  namespace exists, so the flag follows the probe as `--unshare-pid` does.
- *`--tmpfs /sys/class/net`*: a symlink farm — the directories stay reachable
  at `/sys/devices/**/net/*`; a wall built from a list of doors.
- *A trampoline that mounts sysfs from inside*: mount authority in the
  payload's hands unmounts every deny mask (now killed by the deny-set).

## Left open, deliberately

- A confined interactive command has no controlling terminal: Ctrl-C reaches
  ral and the ladder delivers a real `SIGINT`, but `open("/dev/tty")` fails and
  `SIGWINCH` never arrives. The fix — a trampoline inside the envelope that
  `setpgid`s, `SO_PASSCRED` for its pid, `tcsetpgrp` — is a second design;
  `TIOCSTI` is already refused by the seccomp deny-set.
- Rootless containers still refuse the read-only rebind of their locked
  `/etc/hosts` and `/etc/resolv.conf`, so `Restricted` does not launch there.
- Under `grant [net: false]` alone the filesystem is the host's,
  `/sys/class/net` included: `net` governs sockets, not the filesystem's
  description of the host.

Pinned by tests that spawn the envelope (`sandbox::linux::tests`): the grace
signal reaching the payload rather than the monitor, no host pid nameable
inside, `/proc/self` the payload's own on both projections, `/sys/fs/cgroup`
the inode of ral's own cgroup with `/sys/class/net` absent under `Restricted`,
and a confined pipeline stage's trap running (`ral/tests/pipeline.rs`); the
`/sys` binds and their order by
`sys_is_narrowed_to_what_sizes_a_program_and_the_cgroup_tree_is_the_payloads`. See
[[design/grant|grant]], [[internals/capability-enforcement|capability-enforcement]],
`docs/SPEC.md` §12.6 and §12.11.
