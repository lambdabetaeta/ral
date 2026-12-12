---
generated_at_commit: becc34179cf764c11ef623c65e88f8f3d1006b57
verified_at_commit: 90d55e6f
verified_at_date: 2026-12-12
anchors: [StartFailure, StartFailure::settle, Connection, PendingDrains::start, SINK_BUFFER_CAP, Drains::join_under, Prepared::start, Launch::born, Launch::spawn_detached, EnvelopedLaunch::spawn_detached, ProgramLaunch, TerminalHold, drained, Started::collect, spawn_child, Placement::NewSession, process::deadline, WorkerRegistry, Stamp, Owner, builtin_workers, WorkerRow, spawn_detached, Command, Survivor, Capture, decode_utf8_strict, CapturedBytes::peek, Drains::hand_off, Domain::adopt, enclosing, LaunchFailure::DetachInDomain, DETACHED_CGROUP]
---

# Output capture and detachment

**A run captures a child's output by draining its stdout/stderr pipe to
end-of-file, so a process that never closes that pipe is foreground work the run
must wait on to its wall — and `spawn` is the construct that moves such work off
the run onto a session-owned, byte-bounded worker that lives as long as its
owner.** A long-running server is the canonical instance: run inline it stalls
the call to the deadline and is killed with its tree; spawned it returns
instantly and survives until it completes, is cancelled, or the session ends.

## The capture frame: a computation's own bytes

**This section names a different mechanism from the drain-to-EOF story
below, though both swap in a `Sink::Buffer`.** The evaluator's `Capture` node
is inserted only at a binding: when a `let`'s right-hand side resolves to
`F^w Unit`, the checker wraps that computation in `cap M to d. decode d` (`let v = echo hi`; see
[[internals/type-inference|type-inference]] and
[[design/capture|grades and capture]]). A command's value is its output, so the
frame inspects no produced value: `capture : F^w Unit → F Bytes`.

- `CompKind::Capture` pushes `Frame::Capture` (`core/src/shell/evaluator/machine.rs`,
  [[internals/evaluator-machine|evaluator-machine]]) and swaps `shell.io.stdout`
  to a fresh `Sink::Buffer` for the run of its operand, the frame holding the
  sink it replaced.
- On success, `Frame::Capture`'s return rule restores that sink and takes the
  buffer exactly, as `Value::Bytes`; the operand's own value is ignored. The
  text a value boundary reads comes from the `Prim::Decode` node the checker binds
  over it — no frame of its own, since the kernel's `decode` takes a value and
  `step_eval` reads it inline: one trailing terminator stripped, then
  `decode_utf8_strict`, the bind's scope dropped first so the buffer moves into
  the string rather than being copied. A decode failure names `| from-bytes` as
  the route for output that is not valid UTF-8.
- On a halt, `Frame::Capture`'s halt rule restores the sink it replaced and
  drops the buffer, as a `Redirect` aborts its staged writes: a capture that
  does not become its value commits nothing. An `Error` that dropped bytes
  says so once in its hint, never in the record `try` reads; `audit` is where
  a command's output survives.
- An operand may contain an external child. That child's stdout still drains
  through the ordinary pump-to-EOF machinery below. It lands in the
  `Capture` buffer rather than in the terminal.

**A discarded statement writes to `stdout`, wherever that is.** A block is a
nesting of `Bind` and `Seq`, `a; b` being `Seq(a, b)`
([[internals/evaluator-machine|evaluator-machine]]), and stepping it touches no
sink. Inside a capture `stdout` is the buffer, and the capture wraps the whole
right-hand side, so everything the block writes is the value unless an inner
`let` takes it: `let x = !{ echo a; echo b }` prints nothing and binds
`"a\nb"`, while `let x = !{ let y = echo a; echo b }` prints nothing and binds
`b`. A captured stand-in's every statement is captured.

## Capture is a drain to EOF

A captured stream is a `Sink::Buffer` fed by a *pump* — see [[map/core/io-process|io-process]].

- `io::child::Connection` allocates each drain pipe before spawn. Installation
  gives its writer to the launch; `PendingDrains` owns the reader and sink.
  Starting drains creates threads without taking any endpoint from the child.
  Each drain reads to EOF even after destination writes fail, and then flushes
  its watch tail (`core/src/io/child.rs`). Shared stdout/stderr destinations
  have one pipe and one drain on both platforms
  ([[decisions/261109_a-drain-owns-its-reader|a-drain-owns-its-reader]]).
- The pump is joined *after* the child is waited, and after the kill: the
  collector, every external's one waiter, files the child's end, and its
  settlement then disposes of a guest command's domain, joins the pump
  handles under the scope, and only then reads the ending (`drained`,
  `core/src/shell/exec/pipeline/collect.rs`, [[map/core/runtime|runtime]]). A
  foreground command returns only once every byte the child wrote has been
  copied and the pipe has closed.
- Every failed start retains its already-started drains in `StartFailure`
  until caller settlement, before the error is returned. This does not change
  audit/surface publication timing. A lone run settles immediately; a pipeline
  first rolls back and joins, even if no stage
  registered. A handoff or confinement refusal can follow exec and output:
  `Launch::born` kills an envelope's named payload group and the fresh group
  its applied step leads, and no other, before reaping its child; it then
  restores retained terminal state and kills a guest command's domain. A joined child's descendants
  remain its enclosing owner's responsibility, so drain settlement cannot
  block that owner's launch rollback. The failed-start join has an empty kill
  callback; it never addresses a numeric group ID after reap.
- The join never delays the terminal: a lone command's or pipeline's opaque
  `TerminalHold` is reclaimed once its tenants are dead, before pumps are
  joined. An envelope's restoration-only hold returns modes without attributing
  a key ([[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]]).
- A join under a cause in force kills the owned group once, a slice at a time:
  a survivor holding the pipe ends the join only when its pipe closes. A child
  cut for a dead write, and a collector dropped by an unwind, *detach* their
  pumps instead of joining them, since a descendant the kill missed could hold
  the pipe for ever ([[invariants/a-teardown-kills-before-it-joins|a-teardown-kills-before-it-joins]]).
- The release condition is *EOF, not exit*. A pipe closes when its last writer's
  descriptor closes — so a child that has itself exited but left a grandchild
  holding the inherited write end keeps the pump blocked.
- **In a synod guest the release is the exit, when a remnant holds the pipe.**
  A command's processes live in its domain. If the domain is still populated
  when the command's own process ends, with no cause in force, the session
  adopts it and its drains are handed off (`Drains::hand_off`): each delivers
  exactly what its pipe holds (`FIONREAD`), every byte the exited process
  wrote, then discards to EOF holding no sink. The capture is exact, nothing
  waits, and a remnant writing to the inherited stream sees no `EPIPE`; its
  later output is discarded, and the report says which streams it held
  ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
  An interior pipeline edge is not cut: its reader waits for the remnant to
  close it, or for the run's cancellation.

## A never-closing pipe stalls the foreground to the wall

- A server holds its stdout open for its whole life, so the drain's read loop
  never sees EOF and the foreground command blocks indefinitely.
- The release is the *foreground deadline*. exarch arms a 30 s wall as a
  disarmable entry on the shared `process::deadline` scheduler (deadlines-as-data);
  on expiry the child's collector, which reads the scope each slice, tears the
  group down.
- A headless exarch external leads a session of its own, and so its own
  process group (`Placement::NewSession`, chosen by `Placement::command` in
  `core/src/process/terminal/job_control.rs` from `Shell::group_owner`, gated by
  [[decisions/260613_terminal-foreground-ownership|terminal-foreground-ownership]]),
  so the cancel SIGTERMs then unconditionally SIGKILLs the *whole group* —
  grandchildren included. Every copy of the write end closes, the pump sees EOF,
  the drain joins, and the call returns at the wall with exit 124. The server dies
  with it.
- The child's own report names the cause, not the signal: a death by the
  deadline's own teardown signal is attributed to `TimedOut`
  ([[internals/cancellation|cancellation]]), so the command reads `timed out`
  at status 124 rather than `killed by signal 15`.
- This is correct, not a defect: an inline command that never closes its pipe is
  genuinely work the run cannot finish, so the run bounds it and tears down its
  tree. In a synod guest only a command whose own process never exits stalls
  so; a daemon that outlives its command is adopted instead (above). The cancel→drain→collect path is the same one pipelines reap by
  ([[internals/pipeline-execution|pipeline-execution]]).

## `spawn` moves the work off the run

A worker born in a run hangs off the durable root, not the run (one born inside
another worker hangs under that worker): the *handle* is its evidence
([[decisions/260616_concurrency-primitives-detached-vs-structured|concurrency-detached-vs-structured]]).

- `spawn { … }` reifies a `Value::Handle` and runs the body on a worker thread
  parented at the *durable root*, not the swappable foreground scope
  ([[decisions/260616_unify-turn-evaluation|unify-turn-evaluation]]). The 30 s wall
  never reaches it, so the worker survives the run.
- `spawn` returns the handle the instant the thread starts; the run does not
  wait. A server spawned this way keeps running while the launching run returns in
  milliseconds.
- The worker's output goes to its *own* per-handle buffer — `spawn_child` wires the
  child's `stdout`/`stderr` to fresh `new_buffer()` sinks
  (`core/src/shell/builtins/concurrency/birth.rs`), drained into the handle's result only
  when the worker settles it. There is no run-owned pipe for it to hold open, so the run cannot
  stall on it.

## A chatty server is bounded, not unbounded

- Ordinary capture and worker buffers are capped at 16 MiB (`SINK_BUFFER_CAP`). Past the cap
  `CapturedBytes::append` counts the bytes and drops them, keeping an exact prefix — yet the
  write still returns `Ok` (`core/src/io/sink.rs`). No marker enters the stream.
- So the pump keeps reading and discarding after the cap. A server that spews to
  stdout never fills the kernel pipe — it never blocks on a full pipe — and the
  worker's memory stays bounded at ~16 MiB. The worker path has no unbounded-growth
  failure mode, and no undrained-pipe stall.
- Truncation is reported one way: `take` hands back a `Retained`, the prefix and
  the total written, whole iff the two agree. The pump is a thread whose failure
  has no one to raise it to, so the cut cannot be reported on the write path;
  each reader of the `Retained` decides what it means. Where the bytes *are* the
  value — `capture` — `Frame::Capture`'s return rule refuses a cut prefix once the
  writers have joined, keeping none of it ([[design/capture|capture]]). A worker's
  replay (`await`, or a loose worker's at the end) writes the prefix, then a note
  on stderr in ral's voice for each cut stream; `poll` shows the prefix. A
  captured run hands its host the totals on the wire (`Captured =
  Streams<Retained>`), and exarch says the cut on the model's stderr.
- Audit tees have their own 1 MiB retention cap. They keep exact prefixes
  without a marker and count every observed byte. Each stream
  pairs its prefix with its total; a larger total means truncation ([[design/audit|audit]]).

## A worker lives as long as its owner

**Every concurrent block has exactly one owner, fixed at birth, and only its
owner ends it: no policy reaps a running worker for neglect or age**
([[decisions/260616_concurrency-primitives-detached-vs-structured|concurrency-detached-vs-structured]]).

- A *gather* — a `gather { … }`, or a worker's body — owns every `spawn` or
  `watch` born inside it, and has ended every one before it exits
  ([[decisions/261020_gather|gather]]).
- The *session* owns a `spawn` or `watch` worker born outside any gather,
  which ends by completing, by `cancel`, or with the session: dropping the
  shell cancels every registered worker through `Roster`'s `Drop`.
- *Nobody* owns a `detach`ed process: it files nothing here, because it is not
  a worker at all — it is meant to outlive the host
  ([[design/exec|exec]]).

What bounds a forgotten session worker is the session alone: the admission
cap (`Mooring::worker_cap`; exarch's is 64) refuses a birth while `cap` workers
are `running`, `stopping`, or reserved at the spawn door, and teardown cancels
the rest.

- Every worker files a `WorkerEntry` in its shell's `WorkerRegistry` the
  instant it starts (`core/src/shell/runtime/state/workers.rs`): the handle itself
  and its `Owner` — the session, the worker whose body it was born in, or the
  `gather` that owns it. The handle carries the rest: its `WorkerId`,
  its title, and its clock — a birth `Stamp` (one instant on the monotonic
  clock durations are measured on and the wall clock a reader is shown), and
  an end `Stamp` set by `CompletionPermit::finish` once its thread reaches a
  terminal state (`Ready` or `Consumed`), before flushing its deferred surface.
  Every report of time reads those two cells.
- **Identity is the id; the handle is the capability.** A worker's `Handle` is
  held only in the lexical bindings that received it from `spawn` or `watch`
  (pinned against idle pruning by `pins_live_work` while the worker is
  `running` or `stopping`); there is no handle-lookup builtin by id or title.
- **A listing is data.** `workers` (`builtin_workers`) returns one `WorkerRow`
  per `running`, `stopping`, or `ready` entry (`Consumed` entries are omitted):
  its id, title, owner, state (`` `running ``, `` `stopping ``, or `` `ready ``),
  birth time, elapsed seconds and settle time (`settled` is `` `some `` iff
  `state` is `` `ready ``), all derived from a single consistent snapshot per
  handle without claiming it. It never holds a `Value::Handle`, which is not
  ground, so it crosses the engine protocol as any record does; the row type is
  the `` `workers `` probe's, less the host's `retention-left`.
- A finished worker lingers in the registry in `Ready` state, `poll`ed or not,
  until it is claimed (`Consumed`) or retention expires it — the one policy
  that removes an entry: 256 idle ral calls under exarch
  (`SETTLED_WORKER_RETENTION`), swept by `WorkerRegistry::sweep_retention` on
  the host's ral-call epoch. The sweep stamps a `Ready` entry only once any
  owning parent worker is no longer live (`Running` or `Stopping`), so a child
  whose parent is still running cannot expire before the parent joins it.
- A retention reap is atomic with a `ReapNotice` recording what fell and
  why. The engine drains its ledger at each run's own ready boundary
  (`Shell::emit_ready_boundary_notices`, called from `run_framed` just before
  the frame tears down) and pushes it through that run's surface sink as a
  `` `notice `` value, beside the binding-lease's idle-prune notice; exarch
  decodes it back (`Surface::Notice(Notice::Reap)`) into a `Forensic::Reap` record
  that no printer draws. The model's later "where did my result go?" always
  has an answer in the log.

## Reading a spawned server's output (the exarch caveat)

- A server never settles, so `await $h` would block to the wall and unwind —
  sparing the session's worker, via the cancel-aware `first_ready`. But
  `poll $h` is a pull-based read of a *running* (or *stopping*) worker: its
  `` `running `` and `` `stopping `` arms carry a `{stdout, stderr, elapsed}`
  snapshot of the bytes buffered so far and the seconds run, the bytes cloned
  non-destructively (`CapturedBytes::peek`, not the completion `take`), so the buffer
  is left intact and a later `await`/`` `ready `` `poll` still sees everything
  ([[decisions/260702_partial-poll-pending-output|partial-poll-pending-output]]).
  The snapshot is cumulative — each poll of a live worker reports monotonically more
  — and it is capped by `SINK_BUFFER_CAP` like every capture buffer.
- `watch` — the one primitive that *streams* a running worker's output live —
  rides the session surface: each line leaves as one `` `watch [label, line] ``
  value through the session-lived deferred sink (`Sink::Watch`), a batch of one,
  which the REPL host prints through rustyline's external printer above the
  prompt and batch prints to stdout. Only the ral hosts install it
  ([[decisions/260617_watch-repl-builtin|watch-repl-builtin]]); partial `poll`
  is exarch's substitute: not a live stream, but a poll-driven read exarch can
  drive from its own runs.
- So under exarch a server is *fire-and-`poll`-and-`cancel`*: `spawn` it, read its
  accumulated output with `poll $h` on later runs, `cancel $h` when done.
  Polled or not, it runs until `cancel`, `/clear`, or the host's own exit — and
  a server that must still be answering *after* that exit is not a worker at
  all, but a `detach` (below). To keep a full,
  unbounded log past the 16 MiB cap, still
  redirect inside the block to a file — `spawn "docs server" { python3 -m
  http.server > srv.log 2>&1 }` — and read the file on later runs.

## `detach` leaves the machine, not just the run

**Every mechanism above is in-process: the pump, the buffer cap, the registry
all presuppose a thread the session can still reach.** `detach` gives
that up — the thing to escape is not the session but the parent's *observation*
of the child's pgid. It is a first-class value with type
`String → String → [String] → F [pid: Int, desc: String]`, called as
`detach desc program [args]`. A binding, not a handler, stubs `detach`.

- Everything up to the birth is the ordinary external-command machinery —
  `Command::from_name`, `Command::lookup`, `Command::admit`, and the vetting and
  launch any external is prepared with, surrendered here (`Prepared::detach`,
  `core/src/shell/exec/command/detach.rs`) — so the grant judges the call
  exactly as it judges any exec. Program lookup bypasses bindings and the
  whole handler stack, including base frames, as `^program` does; an
  intercepted program name is never refused merely for having a handler.
  Only the last act differs: `Prepared::detach` matches `ProgramLaunch` to the direct or
  enveloped `spawn_detached`. The inner `Launch::spawn_detached` **double-forks**. The intermediate exits at
  once and hands the grandchild's pid back over a pipe, so no collector
  ever records the pgid its kills address. Reaching the same lifetime by
  hiding a worker outside the session's `DurableRoot` cancel scope was
  rejected: it defeats the signal but leaves the child holding a pipe that
  closes at exit, killing anything that logs.
- The grandchild severs the rest **itself**: `setsid()` in its own body, since a
  bare double fork leaves its pgid naming the intermediate's recycled pid; and
  fd 0, fd 1, fd 2 all on `/dev/null`. There is no pump, so none of the
  drain-to-EOF story above applies, and no `SINK_BUFFER_CAP` — there is nothing
  to buffer.
- What comes back is a **receipt** — `{ pid, desc }`, an `F [pid: Int, desc: String]`
  record rather than a `Value::Handle` — and nothing is written anywhere. So there is no
  registry entry, nothing for `cancel_all` to reach, and no exit status:
  the session never waited and cannot. The survivor is *mute*: a program worth
  outliving a session keeps its own log, and the only way to learn whether it is
  still alive is to probe what it serves.
- **A report failure surrenders too.** Direct trampoline and enveloped
  launches hear the first word after detached birth. A refusal or stop returns
  an error without killing the survivor; a surrendered trampoline hands over
  no group, and none is awaited.
  Launcher attribution applies only to the fork's own exec error, not to the
  payload's later `unstarted(errno)`.
- **A successful spawn means the grandchild exec'd.** A later failure to reap
  the intermediate or recover the pid is `Survivor::Unnamed`: the user is told
  a program runs that nothing can stop by pid.
- The verb is **absent, not vetoed**, wherever the host omits it. Installation
  is Unix-only, where the double fork exists. Whether a given *call* may use
  the verb is asked of the live grant stack
  (`GrantStack::permits(Flag::Shell(ShellVerb::Detach))`) and answered as
  a refusal, a `shell` list without `` `detach ``
  ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]).
- A survivor born under a projection **keeps it for life**. Preparation
  renders the frame's confinement into the launch exactly as for a child the
  session keeps; `Ownership::Surrendered`, which only the `detach` builtin
  asks for, drops only the two ties between the
  session and the envelope — death (`--die-with-parent`, which against a double
  fork would kill the survivor moments after birth or never fire at all) and
  address (the warrant's `surrendered`, so the trampoline hands over no group,
  there being no session left to address it). The
  namespaces stay: the envelope's init outlives the session, so the daemon
  runs confined until it exits, its `getpid()` namespace-local and its process
  invisible from inside any later grant. Nothing later can widen what it may
  touch, because nothing later can name it
  ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]).
- In a guest, all survivors join **one shared `ral-exec/detached` leaf**,
  limited as one command is, and runs as the one guest uid, `GUEST_ID`. A launch holds
  no teardown authority over that leaf, even if preparation or exec fails.
  A session's end reaches only its own commands and their remnants; machine
  halt reaches both ([[map/core/io-process|io-process]]).
- **Only the session's own shell detaches.** A ral running inside a guest
  command's domain, below `ral-exec/` but outside `detached`, refuses `detach`
  before preparing anything (`LaunchFailure::DetachInDomain`, read from
  `/proc/self/cgroup` by `enclosing`): the domain ends with its command or its
  session, so nothing started there could outlive it. A program that
  daemonises there is adopted by the session instead.
- A detached row has no place in a resident fold even if one wanted the
  ledger's uniformity, because that fold demands `cancel()` and every answer is
  wrong — a no-op lies about the edge, a `kill` re-asserts the ownership the
  verb exists to renounce ([[design/residency|residency]]).

See also
[[design/exec|exec]] (the detached program and its receipt),
[[decisions/260616_concurrency-primitives-detached-vs-structured|concurrency-detached-vs-structured]]
(why a handle marks a worker),
[[decisions/260616_unify-turn-evaluation|unify-turn-evaluation]] (the root/foreground
split and the reaper), [[map/exarch/shell-eval|shell-eval]] (the frame that arms the
wall and captures the bytes), [[internals/binding-leases|binding-leases]] (the
scratch-name ledger on the same ral-call clock as retention),
[[map/core/io-process|io-process]], and `docs/SPEC.md` §11.2, §11.4, §11.5.
