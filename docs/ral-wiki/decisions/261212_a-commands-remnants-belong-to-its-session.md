---
status: active
amended_by: [decisions/261224_a-guest-install-is-the-engines]
verified_at_commit: c6a023bd9
verified_at_date: 2026-12-20
anchors: [Session::admit, Domain, Admission, Domain::adopt, Domain::abandon, CgroupNotice, Drains::hand_off, amend, enclosing, LaunchFailure::DetachInDomain, TEARDOWN_GRACE, session_cgroup]
---

# A command's remnants belong to its session

**In a synod guest every process a command starts lives in a cgroup only that command may kill, its domain; when the command's own process ends, a populated domain's remnants pass to the session, which reports them and kills them when it ends.** Nothing waits for a remnant, and nothing leaves the session but `detach`. The rule is [[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]].

## Context

- In bash a background process either escapes for good (`&`, `nohup`, `disown`, `setsid`, with `SIGHUP` as an accidental lifetime) or holds a captured pipe open indefinitely (`ssh host 'cmd &'`).
- The guest jail ([[internals/the-guest|the-guest]]) killed each kept command's cgroup leaf at settlement, so a daemonising command (a tmux or sccache server) lost its daemon the moment it returned.

## Decision

- **Hierarchy.** `ral-exec/` holds one `session-<n>/` per engine beside `ral-exec/detached/`. Init numbers sessions from a counter it never reuses, makes the directory before spawning the engine, passes its path, and holds its descriptor until after the reap. The engine names its leaves `exec-<k>` from an in-memory counter: no name derives from a pid. One engine is one session.
- **Admission.** `Session::admit` makes the leaf with `mkdirat` on the held session descriptor and returns the `Domain` beside an `Admission`, the leaf's `cgroup.procs`, which the child writes before dropping its uid, entering seccomp and exec'ing. Payloads run unprivileged with `NO_NEW_PRIVS` under a root-owned cgroupfs, so nothing migrates into or out of a leaf: one seen empty stays empty.
- **Adoption moves ownership, not processes.** The leaf is already a child of its session, so adoption moves its held descriptor from the command to the session's ledger.
- **Kill or adopt is decided at settlement, from causes alone:**

  | event | the domain |
  |---|---|
  | the command's own process ends, with any status or a signal ral did not send, and no cause is in force | empty: removed; populated or unreadable: adopted; an install's, which is root's: killed |
  | a cause in force: the scope's (Ctrl-C, a wall or deadline, `cancel $h`, a halt, a reader gone above), the collector's teardown, or one it sent | killed, every stage's included |
  | a stage cut for a dead write | that stage's alone, killed |
  | a failed birth or its rollback | killed (`Domain::abandon`) |
  | a kill still populated after `TEARDOWN_GRACE`, or a failed kill or observation | reported; the leaf joins the ledger unkilled |
  | the session's end, for any cause | init kills `session-<n>`, remnants included, and removes it |
  | top-level `detach` | no domain: the process joins `ral-exec/detached` and outlives the session |

  The primary's exit status stays the command's outcome; adoption is not a failure.
- **Output at adoption.** Each drain settles a finite prefix before publication. Publication waits for sink release, not for descendants to close their pipes; the drain discards any later writes without the sink, so a remnant does not get `EPIPE` ([[internals/output-capture-and-detachment|output capture and detachment]]).
- **Report.** Adoptions queue on the session as `CgroupNotice`; each run's ready boundary writes them to that run's stderr, outside any capture, naming at most three processes, then one hint:

  ```text
  ral: `tmux new -d -s build` left 1 process running: tmux (4711). The session adopted it; it is killed when the session ends.
  ral: hint: stop it with its own command, or start a program meant to outlive the session with `detach`.
  ```

- **`detach` inside a domain is refused** before anything is prepared (`LaunchFailure::DetachInDomain`): the kernel would contain it anyway, and the refusal keeps the message honest.
- **Residency.** Remnants are session-bound residents of the processes kind ([[design/residency|residency]]), probed by `pids.current` and listed as `RetainedCgroupRow`s in exarch's `/resources`. They carry no capability: no verb lists or kills them.
- **Failure.** A failed domain step, or a kill still populated after the grace, is `LaunchFailure::Domain`. Settlement amends the ending with it (`amend`): it displaces `Ok`, or the program's own error, kept as context; it never displaces an exit or a stop, and then reaches the session's news instead.

## Rejected

- **Migrating processes into a session cgroup:** reads numeric pids and writes them as root, racing forks and possibly moving a stranger with a reused pid; cgroup2 refuses renames.
- **Adopting into the innermost worker or gather**, passing remnants up on return: would keep `cancel $h` total at the cost of a second adopter; the session is the one.
- **A capability to end a remnant:** only its own command ends it early; a probe row suffices.
- **Refusing output after adoption:** a remnant writing to an inherited stream would die of `EPIPE`.

## Consequences

- A daemon is visible, reported and bounded by its session, and a held capture never stalls a command; escape is the explicit, granted `detach`.
- **Two exceptions are recorded.** An adopted remnant survives a later `cancel $h` and outlives its worker ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]); a cancel while the command runs still kills its domain. And remnants are a residency population with no capability.
- An interior pipeline edge is the downstream program's input: `sh -c 'server &' | grep x` waits on the remnant's copy of the edge, which is `grep` reading its own input.
- A session is killed and observed through its held descriptor after the reap, so a reused pid reaches no other engine's commands; init kills again on every populated observation, since orphans of an engine that died mid-fork can still join.
- The event table is the contract other platforms inherit; on Windows nested Jobs under a `KILL_ON_JOB_CLOSE` session Job would carry adoption over.

## Where

- `core/src/process/domain.rs`, `core/src/process/domain/linux.rs`: `Session`, `Domain`, `Admission`, `CgroupNotice`, the remnant ledger, `enclosing`.
- `core/src/process/jail.rs`, `core/src/process/jail/linux.rs`: `GuestJail` and the detached leaf.
- `Drains::hand_off`: `core/src/io/child.rs`. Settlement (`drained`, `disposed`, `amend`, `kill_live`): `core/src/shell/exec/pipeline/collect.rs`.
- The report: `core/src/shell/run/notices.rs`. The probe: `Probe::RetainedCgroups`, `RetainedCgroupRow`, `exarch/src/agent/resources.rs`.
- The refusal: `core/src/shell/exec/command/detach.rs`.
- Init's side: `session_cgroup` and `DETACHED_CGROUP` (`guest-abi/src/layout.rs`), `Cgroup` (`ral-guest/src/cgroup.rs`), `EngineTable` (`ral-guest/src/init/engine_table.rs`).
- See also [[design/exec|exec]], [[internals/pipeline-execution|pipeline-execution]], [[internals/output-capture-and-detachment|output-capture-and-detachment]], [[decisions/260727_detach-under-a-grant|detach-under-a-grant]], [[related/process-lifetime-domains|process-lifetime-domains]], `docs/SPEC.md` §11.1, §11.7, §30.2.
