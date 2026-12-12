---
status: active
generated_at_commit: 90d55e6f
generated_at_date: 2026-12-12
verified_at_commit: 90d55e6f
verified_at_date: 2026-12-12
anchors: [Session, Domain, Admission, Adoption, News, Remnant, Fate, Session::open, Session::admit, Session::take_news, Session::queue_failure, Session::remnants, Domain::kill, Domain::populated, Domain::finish, Domain::release, Domain::adopt, Domain::abandon, enclosing, Drains::hand_off, drained, disposed, amend, kill_live, StageHandle::cut, RemnantRow, Probe::Remnants, DomainFailure, DomainStep, LaunchFailure::DetachInDomain, GuestJail, TEARDOWN_GRACE, Fleet, Cgroup, Cgroup::finish, SESSION_GRACE, session_cgroup, DETACHED_CGROUP]
---

# A command's remnants belong to its session

**In a synod guest every process a command starts lives in a cgroup only that
command may kill, its *domain*. When the command's own process ends, an empty
domain is removed; a populated one holds the command's *remnants* (a tmux or
sccache server), which pass to the command's session. The session reports
them and kills them when it ends.** Nothing waits for a remnant, and nothing
leaves the session but `detach`.

## Context

In bash a background process either escapes for good (`&`, `nohup`, `disown`,
`setsid`, with `SIGHUP` as an accidental lifetime) or holds a captured pipe
open indefinitely (`ssh host 'cmd &'`). The guest jail put each kept command
in a transient cgroup leaf and killed it at settlement, so a daemonising
command lost its daemon the moment it returned. Leaves were named from a
guest-wide sequence file and grouped under `engine-<pid>`, and init cleaned a
dead engine's tree by that pid-named path, which a new engine could reuse.

## Decision

- **Hierarchy.** `ral-exec/` holds one `session-<n>/` per engine, beside
  `ral-exec/detached/`. Init numbers sessions from its fleet's counter, never
  reusing one, makes the directory with the controllers enabled before the
  engine's spawn, passes its path as the engine's one argument, and holds its
  descriptor until after the reap. The engine names its leaves `exec-<k>` from
  an in-memory counter, so no name derives from a pid. One engine is one
  session; scopes are not mirrored, since the collector owns each stage's leaf
  whatever launched the stage.
- **Admission.** `Session::admit` makes the leaf with `mkdirat` on the held
  session descriptor and returns the `Domain` beside an `Admission`, the
  leaf's `cgroup.procs`, which the child's pre-exec writes before the uid
  drop, seccomp and exec. The admission drops at birth. Payloads run as
  `GUEST_ID` with `NO_NEW_PRIVS` under a root-owned cgroupfs, so nothing
  migrates into or out of a leaf: one seen at `populated 0` stays empty.
- **Adoption moves ownership, not processes.** A leaf is already a child of
  its session, so adoption moves its held descriptor from the command to the
  session's ledger. Moving the processes is refused: migration would read
  numeric pids and write them as root, racing forks and possibly moving a
  stranger with a reused pid, and cgroupfs refuses renames across parents.
- **Kill or adopt is decided at settlement, from causes alone.**

  | event | the domain |
  |---|---|
  | the command's own process ends, with any status or a signal ral did not send, and no cause is in force | empty: removed; populated: adopted |
  | a cause in force: the scope's (Ctrl-C, a wall or deadline, `cancel $h`, a gather or worker halt, a root abort, a reader gone above), the collector's teardown (a sibling's `exit`, failure or panic, the anchor's death), or one it sent | killed: every stage's, filed stages included |
  | a stage cut for a dead write | that stage's alone, killed |
  | a failed birth or its rollback | killed (`Domain::abandon`) |
  | a collector dropped by an unwind | `Drop` requests `cgroup.kill`; the session's end removes the leaf |
  | a kill still populated after `TEARDOWN_GRACE`, or a kill or observation that fails | reported; the leaf joins the ledger, *unkilled* |
  | the session's end: its engine exits, for any cause | init kills `session-<n>`, remnants included, then removes it |
  | machine halt, folder maintenance | the kill of all of `ral-exec`, unchanged |
  | top-level `detach` | no domain: the process joins `ral-exec/detached` and outlives the session |

  The primary's exit status stays the command's outcome; adoption is not a
  failure. A domain whose population cannot be read is adopted as well:
  nothing waits on it, and the session's end kills it.
- **Output at adoption.** Once the primary has exited, every byte it wrote is
  in its pipes. So each drain delivers exactly what its pipe holds
  (`FIONREAD`), then discards to EOF holding no sink (`Drains::hand_off`). The
  capture stays deterministic, nothing waits, and a remnant logging to an
  inherited stdout is not killed by `EPIPE`. An interior pipeline edge is the
  downstream program's own input: it reads until the remnant closes the edge
  or the run is cancelled.
- **Report.** Adoptions queue on the session as `News`. Each run's ready
  boundary writes them to that run's stderr, beside the large-binding
  warning, so they reach the agent's tool result and the terminal outside any
  capture or redirect. At most three processes are named, pids and `comm`
  read for display only; a remnant that still held a captured stream says
  that its later output is discarded; one hint line follows the adoptions.

  ```text
  ral: `tmux new -d -s build` left 1 process running: tmux (4711). The session adopted it; it is killed when the session ends.
  ral: hint: stop it with its own command, or start a program meant to outlive the session with `detach`.
  ```

- **Detach.** Top-level `detach` is unchanged. A ral whose `/proc/self/cgroup`
  lies below `ral-exec/` but outside `detached` refuses `detach` before
  preparing anything (`LaunchFailure::DetachInDomain`), naming its domain. The
  kernel contains such a launch either way; the refusal keeps the message
  honest.
- **Residency.** Remnants are a ledger chapter at grade 1
  ([[design/residency|residency]]). They enter by adoption and leave on their
  own exit or at the session's end. Identity is the command text and the leaf;
  the probe is `pids.current`, listed by `Probe::Remnants` as `RemnantRow`s in
  exarch's `/resources`. They carry no capability: no verb lists or kills them.
- **Failure.** A failed domain step (create, open, kill, observe, remove), or
  a kill still populated after the grace, is ral's cleanup failure,
  `Reason::Launch(LaunchFailure::Domain(_))`. Settlement amends the ending
  with it (`amend`): it displaces `Ok`, or the program's own error, which it
  keeps as context. It never displaces an exit or a stop, which rank higher;
  it then reaches the session's notices instead. Removing a domain observed
  empty is one checked `unlinkat`, with no retry.

## Two recorded exceptions

- **Hereditary cancellation**
  ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).
  A remnant, once adopted, survives a later `cancel $h` and outlives its
  worker. A cancel that arrives while the command still runs still kills its
  domain. `await $h` is still `B` run here: a remnant goes to the session
  whether its command ran inline or in a worker.
- **A resident has a capability** ([[design/residency|residency]]). Remnants
  are a residency population with none; their probe row is all there is.

## Questions settled

- **Adoption stays at the session.** Adopting into the innermost worker or
  gather, passing remnants to its parent on return and killing them on a
  halt, would keep `cancel $h` total; the session remains the one adopter.
- **A probe row is enough.** Only a remnant's own command ends it early; no
  capability to end one is added.
- **Output after adoption is discarded**, never refused, so a remnant writing
  to an inherited stream does not see `EPIPE`.
- **The interior-edge wait is accepted.** `sh -c 'server &' | grep x` waits on
  the remnant's copy of the edge: that is `grep` reading its own input.

## Consequences

- A daemon is visible, reported and bounded by its session, and a held
  capture never stalls a command. Escape is the explicit, granted `detach`.
- A session is killed and observed through its held descriptor, after the
  reap, so admission to it has closed and a reused pid reaches no other
  engine's commands; its directory goes by path, which is safe because
  session numbers are never reused. Init kills
  again on every populated observation, since orphans of an engine that died
  mid-fork can still write their pid. A failure goes to the console with the
  session's path and the remaining pids, and the directory stays for halt.
- The kill/adopt events are the contract later platforms inherit. On Windows
  a lone command that owns a Job still waits for it to empty; nested Jobs
  under a `KILL_ON_JOB_CLOSE` session Job would carry adoption over.

## Where

- `core/src/process/domain.rs`, `domain/linux.rs`: `Session`, `Domain`,
  `Admission`, `Adoption`, `News`, the ledger of `Remnant`s, `enclosing`.
- `core/src/process/jail{,/linux}.rs`: `GuestJail`, budgets written through a
  domain's directory, and the detached leaf.
- `core/src/io/child.rs`: `Drains::hand_off`.
- `core/src/shell/exec/pipeline/{collect,stage}.rs`: `drained`, `disposed`,
  `amend`, `kill_live`, `StageHandle::cut`.
- `core/src/shell/run.rs`, `core/src/shell/run/news.rs`: the report.
- `core/src/protocol/probe.rs`, `core/src/engine/probe.rs`,
  `exarch/src/agent/resources.rs`: `Probe::Remnants`, `RemnantRow`, the
  `remnants` row.
- `core/src/shell/exec/command/detach.rs`: the refusal.
- `guest-abi/src/layout.rs`, `ral-guest/src/{cgroup,mount}.rs`,
  `ral-guest/src/init/{fleet,halt}.rs`: `session_cgroup`, `DETACHED_CGROUP`,
  init's `Cgroup`, `Fleet`, a session's end.

See [[design/exec|exec]], [[design/residency|residency]],
[[internals/pipeline-execution|pipeline-execution]],
[[internals/output-capture-and-detachment|output-capture-and-detachment]],
[[internals/capability-enforcement#Guest jail|guest jail]],
[[decisions/260727_detach-under-a-grant|detach-under-a-grant]],
[[related/process-lifetime-domains|process-lifetime-domains]], and
`docs/SPEC.md` §11.1, §11.5, §12.11.
