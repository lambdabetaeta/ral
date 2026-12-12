---
verified_at_commit: d080111f
verified_at_date: 2026-12-12
against: [design/exec, design/residency, internals/pipeline-execution, internals/linux-envelope, internals/capability-enforcement, decisions/261212_a-commands-remnants-belong-to-its-session]
---

# Process lifetime domains

**A process group is a signal-delivery set, not an ownership boundary.** A
program may create sessions and groups without intending to outlive its caller.
Three independent obligations underlie [[design/exec|exec]]:

- **Identity:** an operation still addresses the original kernel object.
- **Containment:** descendants cannot leave the owner's termination domain by
  reorganising their processes, and nothing outside joins it once the owner
  closes it.
- **Completion:** the owner knows its domain contains no live process. Sending a
  kill, observing the initial process exit, and receiving output EOF prove
  different things; none alone proves this one.

A fourth obligation is **owner-failure cleanup**: something must still act if
ral itself dies. A destructor cannot provide this after `SIGKILL`.

## Linux

**Cgroup v2 separates lifetime membership from sessions and process groups;
who may move a process between cgroups is decided by access to the cgroup
files, never by the process's uid.** The [cgroup-v2 specification][cgroups]
and the v7.0 [source][cgroup-source] establish:

- A fork inherits cgroup membership. `setsid`, `setpgid`, reparenting, exec
  and closing descriptors do not change it. Only a migration does, and
  `clone3(CLONE_INTO_CGROUP)` is one, which a read-only mount does not stop.
- Writing `1` to a non-root cgroup's `cgroup.kill` kills its subtree; it is
  not a general `SIGTERM` interface. The documentation says a single write
  handles concurrent forks; the v7.0 source does not establish it: a parent
  that reads the kill sequence after the write began, and is signalled only
  after `copy_process`'s fatal-signal check, links a child the walk has
  already passed. Freezing first closes it once admission is closed:
  [`cgroup.freeze`][freezer] reports `frozen 1` only once every member is
  frozen, a child forked while the freeze is set is frozen at birth, and a
  frozen task still dies on `SIGKILL`. A member stopped
  by an outside tracer counts as frozen, and one in uninterruptible sleep can
  hold `frozen 1` off indefinitely.
- `cgroup.events` reports `populated 0` when the subtree has no live process;
  this does not prove zombies have been reaped. A task leaves its cgroup at
  its final context switch, so `populated` can still read `1` just after its
  reap: emptiness is observed, never inferred from a reap. Only a migration
  raises `populated` from zero, so `populated 0` lasts only once admission is
  closed. A successful `rmdir` is lasting regardless: it requires an
  unpopulated cgroup, and a removed one admits nothing. It certifies the
  cgroup; it says nothing of a process moved out before it.
- A migration needs write access to the destination's and the common
  ancestor's `cgroup.procs`; the moved process's uid is never checked. Within
  a delegated subtree, any unconfined process of the owning uid can move any
  process of the subtree it can see into a cgroup its owner considers closed,
  or out of one; to the owner, `chmod` is no barrier.
- Under the `nsdelegate` mount option a cgroup namespace is a migration
  barrier: a migration is refused unless both cgroups lie below the root of
  the namespace in which `cgroup.procs` was opened (for `CLONE_INTO_CGROUP`,
  the caller's), and a file opened inside may not write that root's own
  `cgroup.kill` or `cgroup.freeze`. This keeps in a namespace's members that
  hold no `cgroup.procs` opened outside it; it does nothing against a writer
  outside it.

[systemd delegation][delegation] supplies an exclusive subtree to a service or
scope with `Delegate=`; it is not permission to modify systemd's other cgroups,
and it does not stop the user manager from moving processes for a same-uid
caller. [`AttachProcessesToUnit`][attach] moves a process into any active
delegated unit, a chosen subcgroup included, and `StartTransientUnit` with
`PIDs` moves one into a new [scope][scope-source]. Controller delegation for
resource budgets is a separate requirement from membership and killing.

Neither cgroup creation nor `cgroup.kill` arms cleanup on the owner's death.
A [scope][scope] outlives its creator until it is empty; abandoning it does
not stop it. A transient service whose main process dies, without
`Restart=`, does stop, and with the default `KillMode=control-group` signals
its whole cgroup, delegated subcgroups included ([service][service-source],
[unit][unit-source]). Its stop kill, though, enumerates `cgroup.procs`
([source][cg-kill]), and after its timeouts it logs that processes survived
`SIGKILL` and ends failed with them still inside: it is neither a kill-all
nor a check of emptiness.

A [PID namespace][pidns] is the other containment primitive. In the v7.0
source:

- Membership is fixed at creation. `setns` moves only a process's future
  children, and only into its own namespace or a descendant, so no member
  leaves.
- When init dies, the [kernel][pidns-source] stops allocating pids in the
  namespace, kills every process in it, changed sessions and nested
  namespaces included, and waits for them: once init is reaped every member
  is gone. Neither step is bounded in time.
- A live namespace is not closed. An unconfined process of the uid owning its
  user namespace may [`setns`][nsproxy] into it through init's pidfd and fork
  there; allocation closes only when init dies.
- bwrap's `--die-with-parent` is `PR_SET_PDEATHSIG`, which fires when the
  parent *thread* exits ([source][pdeathsig]). [bwrap][bwrap] arms it only
  after its setup, in init only after forking the program's process, and
  never rechecks the parent: a parent dying in between leaves the namespace
  untied.

A namespace changes PID visibility and needs permission to create it; it is not
a transparent substitute for native host execution. A
[subreaper][subreaper] adopts orphans; adoption is not containment.

**On a host, under the user's own uid, no examined mechanism closes
admission.** Any unconfined process of the owning uid can move a process
into a delegated cgroup, directly or through the user manager, and, in the
upstream kernel, enter a live PID namespace that uid owns. The guest's
arrangement closes it: payloads run under a uid of their own, with
`NO_NEW_PRIVS`, beneath a root-owned cgroupfs
([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

A group-directed [pidfd][pidfd] addresses an original group identity without
converting it back to a recyclable number. It does not contain group members.
The descriptor must be acquired while identity is known, not from a stale PID
reported earlier. Linux 6.9 introduced the group-signalling flag; the
[kernel implementation][pidfd-source] uses the held `struct pid` as the group
identity.

## Windows

**A Job Object can contain descendant processes independently of console
process groups.** Microsoft's [Job Objects][jobs] and [Nested Jobs][nested]
contracts distinguish:

- Normal process creation inherits job membership. An outer job that permits
  neither breakaway mode retains descendants, including members of nested jobs.
  Valid nesting must be checked; not every combination of job restrictions
  admits it.
- `TerminateJobObject` terminates a job and its child jobs.
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` acts when the **last** job handle closes;
  handles retained by other processes change that lifetime.
- Completion-port delivery is [not generally guaranteed][completion], including
  `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO`. Notifications can wake a reader, but
  [accounting state][accounting] must establish completion. Admission must first
  close, as on Linux; a job handle is not a general waitable empty-event.
- A request to an external service is not inherited process creation. Microsoft
  explicitly excludes `Win32_Process.Create` from automatic job association.

## macOS

**No documented or source-visible macOS mechanism kills an inherited
membership set atomically.** This holds for XNU `xnu-12377.121.6` and Apple's
macOS 27 Endpoint Security documentation; it does not exclude a privileged or
future mechanism.

- `launchd`'s [documented cleanup][launchd] kills processes with the job's PGID.
  `AbandonProcessGroup=false` does not capture descendants which changed groups.
- XNU's [event header][event-header] says `NOTE_TRACK`, `NOTE_TRACKERR` and
  `NOTE_CHILD` have been unsupported since 10.5; its
  [process filter][event-source] rejects them with `ENOTSUP`. Fork notifications
  and descendant enumeration are not a closed membership set.
- A task joins its parent's coalitions at [creation][task-create], unless a
  privileged or entitled spawn names others, and cannot [change][coalition]
  them after. Creating, terminating or reaping one requires membership in a
  privileged coalition, not merely uid 0. A termination request only marks the
  coalition: admission refuses a coalition only once it is reaped or
  terminated, and it becomes terminated only once empty, so members still
  fork and explicit spawns into it still succeed. No path kills its members.
  Reading a process's coalition ids or listing coalitions
  ([`proc_info`][proc-info]), and listing a coalition's pids
  ([`coalition_info`][coalition-syscall]), take no privilege or same-user
  check, so membership is observable without being actionable.
- [Fork][fork] inherits the parent's persona, which changes only at an
  entitled spawn. `kpersona_dealloc_syscall` [invalidates][persona-source] it,
  after which fork, spawn and exec by its members fail. Allocation and
  invalidation [require][persona] `com.apple.private.persona-mgmt`; root
  alone does not satisfy those checks. Nothing signals a persona's members or
  reports it empty.
- [Audit-token signalling][proc-info] matches the token's pid and pid
  version, then re-finds the same process by unique id after the MAC check
  and before the ordinary signal check; it needs no entitlement. Its
  [libproc declaration][libproc] carries no availability annotation, and its
  SDK status is undocumented. It addresses one process; it supplies no
  membership or admission.
- An inherited Seatbelt rule can mark a run's processes, but finding them is
  a scan. In the source, [`proc_listpids`][proc-info] returns a snapshot, so
  a double-fork defeats an empty scan: the grandchild is born after the
  snapshot, its parent gone before its check. Stopping every marked process
  before killing has no fixpoint. A process reads as [stopped][stop] once its
  hold is placed, but the [hold][task-hold] acts only when each thread returns
  to user space, so a thread inside `fork` completes it and the child is born
  unheld. The ordinary signal check lets any process of the same uid or
  session send `SIGCONT`, and the kernel itself sends it to a newly
  [orphaned group][orphanpg] holding a stopped member, so a kill that orphans
  a group resumes it. Scanning for the marker gives neither kill-all nor
  checked emptiness, and no documented Sandbox interface does.
- Apple documents a [descendants Endpoint Security client][es-descendants],
  marked macOS 27.0, that observes the subtree rooted at the client process
  itself, without root or TCC approval, but needs the
  [Endpoint Security entitlement][es-entitlement], which Apple must grant on
  request. Its documented [event types][es-events] include no fork
  authorisation, and its documented interface cannot kill a process. Unless
  the client runs as root, its subtree cannot execute set-user-id or
  set-group-id programs. Endpoint Security documents
  [dropped events][es-sequence]; a consumer-built PID registry is not thereby
  a proven containment mechanism.

A Linux VM can supply Linux's containment for Linux programs. It cannot make
native macOS executables run unchanged. Requiring a VM is an execution-platform
choice, not an invisible implementation detail.

## Rust implementations examined

**Crates provide useful cleanup mechanisms, but their achieved guarantees differ.**
Published source of the pinned versions, read without executing the crates:

- **[process-wrap 10.0.1][process-wrap]:** its Unix `ProcessGroupChild` signals
  with `killpg`. Session/group changes still escape that delivery; waiting for
  children with `waitpid` does not establish that all historical descendants died.
- **[cosca 0.6.0][cosca]:** macOS `FdMarker` identifies an inherited pipe across
  group changes and reparenting. Its source explicitly documents escape by
  descriptor closing/scrubbing and missed orphan members after credential
  changes. Closing all markers is not proof that all their former holders exited.
- **[procage 0.7.1][procage]:** macOS embeds a per-run marker in the inherited
  Seatbelt policy, detected by contrasting two `mach-lookup` permission queries.
  Unlike an fd marker, ordinary descriptor cleanup does not erase it. However,
  `lifetime::{members,reap,end}` enumerates and kills by numeric PID, for up to
  64 rounds. The loop has no closed-admission barrier, and the source returns
  success on an empty scan. [`Child::kill_all`][procage-child] documents the
  PID-reuse race, and that it fails naming a process running as another user
  after a set-user-id exec; but its marker scan [skips][procage-sys] every
  process whose effective uid differs from the caller's real uid, so a
  set-user-id member that has left the child's tree and process group is
  never found, and `kill_all` returns success while it lives.

An inherited policy is a marker that descriptor scrubbing cannot erase, but
finding its holders is the scan above. Importing the crate unchanged would not
resolve ral's identity-safety obligation; identity-checked audit-token
signalling addresses one part, not the completeness of discovery or closure of
membership.

## What ral currently provides

**Signalling is identity-safe; only the guest meets all four obligations for
its commands.** At the verified revision:

- No number signals anything. An individual Unix child is signalled through
  its `Watch`, which retains its unreaped identity. A group is signalled
  through a `GroupHandle` holding the group's witness: a leader's unreaped
  `Watch`, a pidfd on an envelope payload's original leader, or a Windows
  `JobGroup`
  ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).
  A `Pgid` is a label for placement and diagnostics.
- An envelope's payload group is acquired while its identity is known: the
  trampoline, a member of the group, opens the pidfd and hands it over before
  the program starts, and ral signals it with `PIDFD_SIGNAL_PROCESS_GROUP`. A
  kept confined launch therefore requires Linux 6.9; there is no numeric
  fallback. The pidfd addresses the group and contains nothing
  ([[internals/linux-envelope|Linux envelope]]).
- A guest command is admitted before exec to its *domain*, a cgroup leaf of
  its engine's session, reached only through held descriptors
  ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
  - **Containment.** Payloads run as one unprivileged uid with
    `NO_NEW_PRIVS` under a root-owned cgroupfs, so admission is closed to
    migration once the child's pre-exec has written its pid.
  - **Completion.** A domain read at `populated 0` therefore stays empty.
    A kill under a cause in force writes `cgroup.kill` again on every populated
    reading until `populated 0` or the grace ends, and only then removes the
    leaf, by one checked `unlinkat`; a domain still populated is reported and
    kept.
  - **Ownership.** With no cause in force a populated domain is adopted: the
    session's ledger takes its descriptor, never its processes, so no pid is
    read and written as root.
  - **Owner-failure cleanup** is init's. It makes each session before its
    engine's spawn and holds it by descriptor until after the reap, then
    kills, observes and removes it; a reused pid reaches no other engine's
    commands. Init also holds a pidfd on each engine from its admission and
    sends the halt's TERM and KILL to each engine's group through it.
- On a Linux host an envelope gets a PID namespace where bwrap can build one.
  A kept launch's envelope then kills what its program leaves behind: once
  the program ends, bwrap's monitor exits, `--die-with-parent` kills the
  namespace's init, and the kernel kills the rest, asynchronously to the
  command's settlement. Without a PID namespace, and for an unconfined
  launch, a descendant that leaves its group outlives the command.
- Windows assigns suspended children to Jobs before resuming. A Job that
  cannot be armed with `KILL_ON_JOB_CLOSE` refuses the launch before the child
  exists, and a Job lives as long as its last handle. Completion still relies
  on the completion message, a gap against the stronger contract above.
- Native Unix groups do not retain a descendant which leaves them.

The relevant code is
`core/src/process/{group.rs,group/pidfd.rs,reaper/unix.rs,report.rs,jail.rs,domain.rs}`,
`process/group/windows.rs`, `process/{jail,domain}/linux.rs`,
`core/src/authority/sandbox/linux.rs`,
`shell/exec/pipeline/{collect,stage}.rs`, `ral-guest/src/cgroup.rs` and
`ral-guest/src/init/{fleet,halt}.rs`.
See [[internals/pipeline-execution|pipeline execution]] and
[[design/residency|residency]] for the existing ownership and settlement rules.

## Boundary of the claim

**Containing descendants does not contain every effect they can request.**
A service manager, GUI launcher, remote server, or other already-running deputy
may create work outside the domain. Preventing that requires authority policy
for the deputy, not another process-tree traversal. Likewise, a privileged
payload able to change the containment mechanism's policy is outside that
mechanism's proof unless privilege is separately restricted.

A stable signalling handle and a contained lifetime domain solve different
problems. Neither should be inferred from a numeric PID or PGID, an output pipe,
or the continued existence of a wrapper process.

[process-wrap]: https://docs.rs/crate/process-wrap/10.0.1/source/src/std/process_group.rs
[cosca]: https://docs.rs/crate/cosca/0.6.0/source/src/containment/fdmarker.rs
[procage]: https://docs.rs/crate/procage/0.7.1/source/src/macos/lifetime.rs
[procage-child]: https://docs.rs/crate/procage/0.7.1/source/src/macos/child.rs
[procage-sys]: https://docs.rs/crate/procage/0.7.1/source/src/macos/sys.rs
[cgroups]: https://github.com/torvalds/linux/blob/v7.0/Documentation/admin-guide/cgroup-v2.rst
[cgroup-source]: https://github.com/torvalds/linux/blob/v7.0/kernel/cgroup/cgroup.c
[freezer]: https://github.com/torvalds/linux/blob/v7.0/kernel/cgroup/freezer.c
[delegation]: https://github.com/systemd/systemd/blob/v259/docs/CGROUP_DELEGATION.md
[attach]: https://github.com/systemd/systemd/blob/v259/src/core/dbus-unit.c
[scope]: https://github.com/systemd/systemd/blob/v259/man/systemd.scope.xml
[scope-source]: https://github.com/systemd/systemd/blob/v259/src/core/scope.c
[service-source]: https://github.com/systemd/systemd/blob/v259/src/core/service.c
[unit-source]: https://github.com/systemd/systemd/blob/v259/src/core/unit.c
[cg-kill]: https://github.com/systemd/systemd/blob/v259/src/basic/cgroup-util.c
[pidns]: https://man7.org/linux/man-pages/man7/pid_namespaces.7.html
[pidns-source]: https://github.com/torvalds/linux/blob/v7.0/kernel/pid_namespace.c
[nsproxy]: https://github.com/torvalds/linux/blob/v7.0/kernel/nsproxy.c
[pdeathsig]: https://github.com/torvalds/linux/blob/v7.0/kernel/exit.c
[bwrap]: https://github.com/containers/bubblewrap/blob/v0.11.1/bubblewrap.c
[subreaper]: https://man7.org/linux/man-pages/man2/PR_SET_CHILD_SUBREAPER.2const.html
[pidfd]: https://man7.org/linux/man-pages/man2/pidfd_send_signal.2.html
[pidfd-source]: https://github.com/torvalds/linux/blob/v7.0/kernel/signal.c
[jobs]: https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects
[nested]: https://learn.microsoft.com/en-us/windows/win32/procthread/nested-jobs
[completion]: https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_associate_completion_port
[accounting]: https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_accounting_information
[launchd]: https://github.com/apple-oss-distributions/launchd/blob/launchd-842.92.1/man/launchd.plist.5
[event-header]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/sys/event.h
[event-source]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/kern_event.c
[coalition]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/osfmk/kern/coalition.c
[coalition-syscall]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/sys_coalition.c
[persona]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/sys_persona.c
[fork]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/kern_fork.c
[task-create]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/osfmk/kern/task.c
[task-hold]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/osfmk/kern/thread_act.c
[persona-source]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/kern_persona.c
[proc-info]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/proc_info.c
[libproc]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/libsyscall/wrappers/libproc/libproc.h
[stop]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/kern_sig.c
[orphanpg]: https://github.com/apple-oss-distributions/xnu/blob/ac9718fb1af618d5ce8678d0dc6e8a58f252216f/bsd/kern/kern_proc.c
[es-descendants]: https://developer.apple.com/documentation/endpointsecurity/es_new_descendants_client(_:_:)
[es-entitlement]: https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.endpoint-security.client
[es-events]: https://developer.apple.com/documentation/endpointsecurity/es_event_type_t
[es-sequence]: https://developer.apple.com/documentation/endpointsecurity/es_message_t/seq_num
