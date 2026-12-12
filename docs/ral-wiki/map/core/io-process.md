---
generated_at_commit: 90d55e6f
generated_at_date: 2026-12-12
covers_paths: [core/src/io/, core/src/io.rs, core/src/process/, core/src/process.rs]
---

# Map: core / IO & process

The byte plumbing under the [[map/core/evaluator|evaluator]]'s pipelines and
external commands: where a stage's bytes come from and go, the signals and
process groups that govern a foreground child, and the daemon that fires every
scheduled action. **Authority over the controlling terminal is carried as a
value, not re-derived from process state** — the foreground handoff is gated on
an authorised permit reaching the session's [[map/core/shell-state|terminal lease]].

Windows process creation immediately owns both returned handles as
`OwnedHandle`; failed Job Object assignment or thread resumption releases both.
The child keeps the process handle, and the spawning thread releases the thread handle.

## IO — `core/src/io/`

`io/frame.rs` owns length-prefixed JSON framing for protocol channels;
marshalled parents have no inner frame ([[map/core/transport|transport]]).
Process syscall-site declarations live in `process/site.rs`, beside the launch, wait, jail and domain operations they name.

`io/state.rs` holds `Io`, the per-`Shell` streams (stdin / stdout / stderr),
where `stdout` is wherever the running computation writes — a capture buffer,
inside a capture. The terminal snapshot is the `Runtime`'s; interactivity and
*`SessionState::stage: Option<Membership>`* are the session's, stated by each
child's birth — `None` at the top level, the orchestrator;
`Some` for a stage's own children, carrying the group an external spawned
anywhere inside that stage must join — at the stage's own root or nested
arbitrarily deep, thread or process alike — and the stage scope whose causes
the group's owner delivers, so the member's own teardown opens only with a
cause that scope does not hold.
It decides pgid *placement* (a top-level standalone external may lead its own
group so a watchdog cancel can signal the whole subtree through that group's
handle; anything inside a stage joins that stage's pgid) and says whether a child's reader is
the caller or the next stage — never who may foreground. `shell/exec/pipeline/launch.rs`'s
`stage_stdin` resolves a stage thread's stdin against its route — the upstream
edge, or (`ByteIn::Parent`) a duplicate of the parent's own `shell.io.stdin`
— never taking or moving it, since `Source::reader` only ever hands out a
duplicate ([[internals/pipeline-execution|pipeline execution]]).

- `source.rs` — `Source`, a stage's byte input: `Terminal` (fall through to
  fd 0), `Empty` (no input — immediate EOF, child stdin to `/dev/null`, *no*
  fall-through to fd 0), and `Reader(SourceReader)` — a pipe (an upstream
  stage, a here-string) or a file (a `<file` redirect), carrying the scope a
  blocked read samples between slices (`poll.rs`'s `poll_slice`); a cause in
  force reads as EOF, never as an interrupted-read error a retry loop would
  spin on. `Source::reader` never *takes* a source: it hands every consumer —
  a builtin, an external's stdin, a nested stage — a duplicate, the scope left
  behind when a child inherits it, so a stage's
  stdin outlives every command that reads it. `Empty` is also what a child in
  a group of its own that cannot read the terminal gets (`TerminalInput`), and
  what an exarch tool run installs (`RunStdin::Empty`) so a tool command can
  never steal the TUI's terminal; it is kept distinct from `Terminal` precisely
  so denial of byte input and denial of foreground stay separate effects. A
  thread stage 0 at a terminal keeps `Terminal`: its externals inherit it, and
  a reading builtin refuses it with `no input` (`stdin_reader`).
- `sink.rs` — `Sink`, byte output and destination identity:
  stdout, stderr, redirect file, in-memory `ByteBuffer` capture, tee, a
  watched worker's line surface (`Watch`, each whole line handed to a line
  function the builtin builds around `WatchEvent`, so `io` knows no deferred
  sink), a stage thread's pipe edge (`Sink::Pipe { writer, edge, stage }`,
  `stage` naming the writing stage's node for its reader-gone stop; the scope
  a write polls is handed in, `write_under`). `same_destination` says whether
  two sinks deliver to one destination, deciding whether a child's stderr may
  share stdout's descriptor.
  A `ByteBuffer` is `Arc<CapturedBytes>`: the prefix and its total byte count
  under one mutex, with a retention cap and no marker. Its readers are `take`,
  which drains the prefix into a `Retained` (prefix and total, whole iff they
  agree), and `peek`, which copies the prefix without draining (`poll`).
  `new_buffer` keeps 16 MiB; the audit tee retains its caller's smaller prefix.
  The write path cannot report the cap — a pump returns `()` from its own
  thread — so the `Retained` is read once the writers have joined, and each
  reader decides what a cut means ([[design/capture|capture]]).
  `streams.rs` — `Streams<T> { stdout, stderr }` with `map`, `as_ref`, `both`,
  `unzip` and `named`: every per-stream pair (a run's capture, a handle's
  buffers and `CompletedHandle`, the audit tee, `Captured`, `fact::Io`,
  `AuditIo`).
- `child.rs` — `Connection` borrows shell sources and sinks, or consumes a
  downstream writer through `to_pipe`. `Source::child_stdio` lends stdin;
  output binding inherits matching standard streams, lends files and pipes,
  and allocates a reader/writer pair for every drain. `install` moves child
  endpoints to `Launch`; `PendingDrains` retains each reader with its sink.
  `start` produces `Drains` without inspecting a child. Shared destinations
  use one binding and `Launch::dup_stdout_to_stderr` on Unix and Windows.
  `Drains::join_under` waits explicitly, including when the caller settles
  `Prepared::start`'s `StartFailure` after any pipeline rollback and join;
  dropping drains stays non-blocking and detaches them. On Linux each drain
  polls its reader beside an eventfd: `Drains::hand_off`, the settlement of a
  guest command adopted or left unkilled, cuts every drain, which delivers what its pipe holds
  (`FIONREAD`), lets go of its sink and discards to EOF; it returns the
  streams a remnant still held, once every drain delivered, never at EOF.
  See [[decisions/261109_a-drain-owns-its-reader|a-drain-owns-its-reader]].
- `poll.rs` — `poll_slice`, the one sliced fd wait (Unix): wait for readiness
  for at most `POLL_SLICE`, `EINTR` retried against the slice's own deadline.
  A blocked pipe write (`Sink::write_under`) or read (`read_interruptible`)
  is a loop of (read the scope; one slice), so another thread ends it by
  striking a scope, never by waking it. Windows cannot poll an anonymous
  pipe: the thread waiting on the blocked one aborts its call (`interrupt`,
  `CancelSynchronousIo`), the collector a thread stage's and
  `Drains::join_under` a pump's, and the aborted read or write (`aborted`)
  re-reads its scope and, under a shield, retries; an aborted write is never
  retried, since its delivered prefix is unknown (a stop under a cause, an
  error under a shield). Writes go a 4 KiB chunk at a time, so the
  sentinel's one read lands one
  ([[internals/cancellation|cancellation]]).
- `ansi.rs` — terminal escape vocabulary only: SGR constants, OSC builders,
  and escape-sequence scanning. Whether a sequence may be emitted is
  `terminal`'s decision.
- `terminal.rs` — `TerminalState`: cached startup isatty / ANSI / NO_COLOR /
  mode bits. `startup_foreground` records whether ral's group owned the
  controlling terminal's foreground at entry; it is not a per-handoff
  oracle but the lease's *mint condition*
  ([[decisions/260613_terminal-foreground-ownership|terminal-foreground-ownership]]).
  On Windows it also owns `console_mode_snapshot` / `restore_console_mode`,
  the termios-snapshot analogue a panic hook restores a raw-mode console
  through.

Redirect reads and writes — `< file`, `> file` and friends — open through the
`File` source/sink here, and the runtime emits a byte-level I/O door at each:
the read fires eagerly when stdin is redirected, and every write at frame settle
with its target before and after — a stream `committed` whatever its body did,
an atomic `>` committed, aborted or failed. The event shapes and their card
rendering belong to [[map/exarch/io-surface|io-surface]].

## Process — `core/src/process/`

- `outcome.rs`: `Signal` and `WaitOutcome`. `WaitOutcome::cancelled_by` names
  the cause for a death by one of the cause's `signals_of` (grace, key, kill),
  read off the one reader `WaitOutcome::death`, and `WaitOutcome::failure` is
  the `fact::Failure` of any other end, which `command::ending`
  turns into the run's stop or failure; no death mints a cause, so a torn-down child reports the cause,
  an expired time limit, a `cancel`, an interrupt or a shutdown, exactly as a
  poll point does, while a signal from outside ral still reports its number
  ([[internals/cancellation|cancellation]]). `cancelled_by` takes `cause: Option<
  CancelCause>`, the strongest cause in force when the child ended, joined by `max`
  where two parties each ended it — a cancellation in force outranks the
  collector's reader-gone kill (raised only once the sentinel hears a dead
  write) by that order rather than by a special case. It is the sole input to
  forgiveness for an external, which keeps a failure only for a death the
  collector did not cause; the rule is fixed in
  [[internals/pipeline-execution|pipeline-execution]], and the kill precedes
  the wait, so it cannot rewrite a recorded status
  ([[decisions/260820_a-stage-ral-stopped-has-no-failure|a-stage-ral-stopped-has-no-failure]],
  [[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- `spawn_lock.rs` — platform-specific process-wide spawn locks. Apple's `RwLock`
  closes the fork/`CLOEXEC` race: neither `pipe2` nor `SOCK_CLOEXEC` is
  atomic there, so a `fork` racing a pipe's create-then-`fcntl` window can hand
  an exec'd child a fd it should never have inherited. `cloexec_pipe` /
  `cloexec_socketpair` take the shared side; `spawn(cmd)` is the *only* fork
  door, holding the exclusive side around `Command::spawn` and nothing else —
  a `.output()`/`.status()` caller must spawn through it and wait outside the
  lock, or a child's whole lifetime would block every other thread's fd
  creation. `clippy.toml`'s `disallowed-methods` enforces both doors on this
  target. Windows' `lock_inheritance` mutex covers raw `Launch` creation and
  temporary inherit-flag restoration alongside helper-backed `Command::spawn`;
  it ends before Job Object placement/resume and waits. An explicit handle list
  restricts the raw child only, not another inheriting child; dependency spawns
  outside ral's helpers remain outside this lock. Linux has no lock.
- `terminal/lease.rs` — the session's `TerminalLease`, run-local `TerminalAccess`,
  and affine `TerminalPermit`. `TerminalAccess::reach` requires a session lease:
  `Denied` never reaches it, `Leased` only with terminal-bound stdout, and
  `ExplicitLoan` regardless of stdout. Only a permit can capture state.
  `RequestedTerminalAccess` is the only terminal-module type public outside
  core; hosts request access, while session construction mints and stores
  the lease internally.
  See [[map/core/shell-state|shell-state]] and
  [[decisions/260619_terminal-lease|terminal-lease]].
- `deadline.rs` — one lazily started, process-global daemon (`ral-deadline`)
  owning a min-ordered heap of `(when, action)` entries, firing each at its
  `Instant`. *Deadlines are data*, not a thread per worker: `arm_lifetime` /
  `arm_callback` push an entry and return a `#[must_use]` `Deadline` guard —
  dropped, the entry disarms; `keep`-consumed, it fires regardless (the
  fire-and-forget mode for actions that outlive their arming call).
  The fired action is `Cancel(scope) | Run(closure)`: `Cancel` cancels a
  `ScopeNode` with `CancelCause::TimedOut` (the foreground wall); `Run`
  invokes an opaque host closure once, the shape a scheduled
  wakeup rides — exarch arms a `Run` that posts a prompt and wakes its idle
  loop, and an agent worker arms a `Run` that cancels its own token at
  its ceiling. The scheduler stays ignorant of
  prompts, cron, and sessions;
  recurrence is not a scheduler concept — a recurring producer re-arms from
  inside its own `Run`, fired outside the heap lock so it cannot deadlock
  ([[decisions/260617_scheduled-wakeups|scheduled-wakeups]],
  [[decisions/260616_concurrency-primitives-detached-vs-structured|concurrency-primitives]]).
- `reaper.rs` — the process-wide child watch, the one door onto a wait:
  `ChildHandle::into_watch` is how every spawned child reaches it,
  `spawn_detached`'s intermediate included, `reaper::watch` being private to
  `process`. `Watch::kill` is `signal(KILL)`; `Watch::leader_group` lends the
  group signal the unreaped child pins. A `SIGCHLD` handler on Unix
  (`reaper/unix.rs`), without `SA_RESTART`, whose whole body is a write to a
  self-pipe, and a thread that per wake
  asks each watched pid two `waitid` questions — a stop, consumed and
  answered with `SIGCONT` on the spot so it never reaches a subscriber and
  is never re-reported on every wake, and an exit, observed with `WNOWAIT`
  and left as a zombie until `Watch::reap`, since the pid would otherwise be
  free for reuse while its owner may still signal it. The exit code is masked
  to a byte, as `waitpid` would report it: Darwin's `waitid` returns all of
  `exit()`'s argument, so macOS bash 3.2's syntax-error 258 would otherwise
  surface as 258 instead of 2. *Not reaping is the
  point*: holding the zombie is what closes pid reuse structurally, rather
  than by care. Windows watches the same shape (`reaper/windows.rs`) via
  `RegisterWaitForSingleObject`, where a stop cannot arise. Every subscriber
  names its own event type — the pipeline collector's `Event::Ended`, the
  standalone command's bare `WaitOutcome` channel, `spawn_detached`'s own —
  over `WaitOutcome`, the reaper's one wire type.
- `cancel.rs` — the cause-bearing scope tree (`Scope` read, `ScopeNode` written,
  `DurableRoot`, `CancelCause`) for structured-concurrency cancellation,
  polled cooperatively in hot loops
  ([[decisions/260504_hot-path-cancellation|hot-path-cancellation]]). A scope's
  cancellation is a *join*: one private `resolve` over its chain's flags,
  naming the outermost node that attains it (`ScopeId`) and masking at a
  shielded node (`shielded`) within the grace from the chain's first strike.
  `Scope::poll` returns `Result<(), Cancellation>` — cause and owner, no
  runtime error or escape. `shell/runtime/flow.rs` converts it to a
  non-catchable `Break::stopped`, preserving both; `Shell::poll` is that adapter.
  `POLL_SLICE` is every sliced wait's period. A
  signal handler raises an ambient cause instead — `REQUESTED_ROOT`, an
  absolute `AtomicU8`, or an interrupt on the `INTERRUPTS` count — which no
  scope folds: `forward_ambient` hands each to a host thread, which forwards it
  to its engine as `Control`; its `AmbientForward` guard, on drop, unregisters,
  drains the queued causes and joins that thread, so no callback outlives it
  ([[internals/cancellation|cancellation]]).
- `fatal.rs` — `Fatal<T>`, a terminal failure latched once: the first cause
  stands. Latching cancels the bound `ScopeNode` with `Cancelled` under the
  lock that records the cause, so a standing cause implies an ended life.
  A life bound after the latch is cancelled at once; `unbind` releases one
  unended. The carriers' severance and exarch's record writer are each one.
- `signal.rs` — *signals are causes*: the platform handlers raise each
  delivered signal as an ambient cause a host forwards — SIGINT → foreground
  interrupt, SIGQUIT → root `Aborted`, SIGTERM/SIGHUP → root `Terminated`, a
  closed `RootCause` read from the `GESTURES` key table — so one
  cancel-aware wait loop serves user interrupts, timeouts, and termination
  alike ([[decisions/260706_signals-are-causes|signals-are-causes]]).
  The poll point is `Shell::poll`, scope-only; `clear` is the boundary
  acknowledgment; the `ESCALATION` counter backs only the third-delivery
  `_exit` ladder (`escalation_pending` is the probe), whose `_exit` reads
  the signal's cause's code. A raw-mode frontend's Esc drives the same
  non-escalating foreground cancel
  ([[decisions/260608_esc-non-escalating-interrupt|esc-non-escalating-interrupt]]).
  `signals_of` is one function over each platform's `grace_signal`,
  `gesture_signal` and `KILL`. Unix's one install is `install(sig,
  Disposition)`: `Interrupt` (a bare `request_interrupt()`, with no delivery
  of its own, since a pipeline's processes hear a cancellation through the
  collector), `Shutdown` (the signal's cause, ticking the ladder), `Abort`
  (the signal's cause, unescalated: Ctrl-`\`), `Ignore`, `Default`. None
  sets `SA_RESTART`, so a blocked call a handler cuts returns `EINTR` and ral
  retries it; the first install snapshots the inherited ignored
  dispositions. `grace_signal(cause)` is the one
  cause→signal table the one teardown reads, and its rows are
  [[internals/cancellation|cancellation]]'s ([[decisions/260905_one-delivery-path|one-delivery-path]]).
  Platform handlers live in `signal/unix.rs` and `signal/windows.rs`; the
  Windows side carries the console-control ladder in the Unix shape (two
  `request_interrupt()`s, then `ExitProcess`), which signals no process.
- `child.rs` — `ChildHandle`, the spawned child, and `into_watch`, the one
  door from it to the reaper, where a Linux child's `Testimony` amends the
  reaped outcome before any subscriber sees it
  ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).
  On Windows `ChildHandle::group` and the `Watch`'s `group` hand out the Job a
  leader's spawn registered, which the watch holds past its wait.
  Every Unix child wait goes through the
  reaper's `waitid`, the one funnel
  ([[decisions/260720_total-wait-status|total-wait-status]], superseded on
  the pid side).
- `group.rs` — `Pgid`, a label (placement, diagnostics, attribution) that
  signals nothing; the two group capabilities; `Placement` and the
  process-private `Step`. Unix `spawn_with_pgid` (`group/unix.rs`) applies the
  step and returns only the child, while Windows prepares and registers its Job
  without building `Group`. `launch/landing.rs` derives the direct landing
  once, from the request.
  - `LeaderGroup<'a>` is a group signal borrowed from its leader's unreaped
    pin, minted by `Watch::leader_group` and `ChildHandle::leader_group` (on
    Windows, a label alone); its `signal` is
    the one `kill(-pgid)` ral sends to a group it launched.
  - `GroupHandle` owns its witness, shared by cloning: a leader's
    `Arc<Watch>` (`led_by`), a payload's pidfd (`payload`, Linux) or a Windows
    Job (`job`). `signal` (Unix) and `interrupt` (Windows) reach every member;
    `kill` is idempotent; an emptied group's `ESRCH` is ignored
    ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).
  - Who signals a group is `Group` (`Owns`, signalled and killed through a
    handle its collector mints from the leader's watch; `Enveloped(GroupHandle)`
    (Linux only), a confining envelope's payload's, killed whole apart from
    every group ral addresses; `Joins(Membership)`; or `Shares`, ral's own,
    whose children go by pid) and `Membership`, a joined group and its stage
    scope, whose `Joined` is the label on Unix and the `GroupHandle` on
    Windows; who may signal is fixed in
    [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]].
    A group is never waited on.
  - `group/pidfd.rs` (Linux) — `PayloadGroup`, a pidfd on a payload group's
    original leader, admitted by `received` only if the flagged signal 0
    succeeds, and signalled through `pidfd_send_signal` with
    `PIDFD_SIGNAL_PROCESS_GROUP` (a raw syscall, rustix's wrapper taking no
    flags); `group_signalling`, the once-per-process probe whose
    `KernelFeatureFailure::GroupPidfd` refuses a kept confined launch before
    Linux 6.9; `own_group`, the trampoline's `pidfd_open(getpgrp())`.
  - `group/windows.rs` — a group is a `JobGroup`: the Job Object, its
    completion port, the leader's label and process handle, and the members'
    pids and handles, closed by the last `GroupHandle`'s drop, whose
    `KILL_ON_JOB_CLOSE` kills any member left. `prepare_group` arms that limit
    on a fresh job or refuses with `PrepareStep::JobKillOnClose` before the
    child exists; `register_prepared_group` returns the leader's handle or
    records a joiner's process handle; `set_active_process_limit` holds a lock
    of its own across its read-modify-write. `JobGroup::interrupt` is the grace
    an owned group's teardown sends (Ctrl-Break to the leader and each held
    member), before `kill` (`TerminateJobObject`); `try_reap` reads the
    leader's exit once the completion port reports the job empty. A pid gets
    the kill alone.
- `terminal.rs` — private implementation modules with deliberate re-exports
  through `process`. Lease, permit, `PreparedTerminalLoan` and `TerminalHold`
  are crate-visible opaque resources, neither `Clone` nor `Copy`. Callers
  cannot extract saved state or key attribution from a hold.
  - `terminal/job_control.rs` — `GroupOwner`, `Placement::command` and
    `Placement::input`: one owner decision and one requested-input table.
    `Source::offered` is the io-facing interpretation, replacing only a
    withheld `Source::Terminal` with `Empty`, never a pipe or file.
  - `terminal/loan.rs` — infallible `PreparedTerminalLoan::capture` before
    spawn; `lend(LeaderGroup)` after birth returns an opaque hold, or the
    intact preparation with its OS error. Only a fresh group leader in ral's
    session, borrowed from its unreaped pin, can receive a loan. Linux `guard` is process-scoped:
    an envelope retains restoration responsibility without a handoff.
    `TerminalHold` exposes only empty `Default`, `hear`, `pressed` and
    consuming `reclaim`; its representation and `TerminalLoan` are private.
  - `terminal/loan/unix.rs` — private saved foreground and termios, captured
    independently. Handoff sets the foreground, then resumes the whole group:
    pre-handoff terminal access can stop descendants the reaper does not watch.
    Drop restores the foreground as found, then modes with
    `Drain`, under SIGTTOU blocking. A non-controlling tty can still save modes.
    Restoration failures are traced, not returned.
  - `terminal/loan/windows.rs` — infallible capture of any available standard
    console modes, retaining duplicated handles. Drop restores those same
    console objects; handoff succeeds without transferring console ownership.
  - `terminal/keys.rs` — terminal-internal `KeyAttribution`, owned only by a
    lent hold, strikes reported gestures on the run's node. An envelope guard
    restores without attributing keys; Windows `gesture` reports none because
    ral already hears console Ctrl-C directly.
- `limits.rs` — what a child spawned under an active grant may consume: no
  core dump, and a process budget (macOS's fork brake,
  `limits/fork_brake.rs`; a Windows Job Object cap; Linux sets the core limit
  alone). Resource-limit installation is checked; the macOS
  cap respects the inherited hard limit, and
  `limits::failure_hint` offers a conditional process-limit explanation for
  status 128 when no kernel denial was attributed.
  `Launch::limit_resources` arms the pre-exec half, which `ChildSetup::install`
  applies after the session's limits; on Windows the Job Object
  cap is set at the launch boundary (`launched`, `set_active_process_limit`),
  on the child's group's job or a job made for it alone. A budget that cannot
  be armed is an `Err`, never a warning: on macOS the launch is refused at
  build as sandbox-unavailable
  ([[design/two-enforcers|two-enforcers]]).
- `report.rs`: a confined launch's report socket: the `Record`s the trampoline
  writes (`Witness`), and the parent's `Testimony`, which reads the first word
  under the start's scope and amends a Linux child's ending. On Linux a kept
  launch's trampoline first sends `GROUP` with its group's pidfd
  (`Witness::hand_over_group`) and awaits the parent's `ACK`;
  `Testimony::group` receives every tag with `recvmsg(MSG_CMSG_CLOEXEC)` and
  admits exactly one descriptor on that tag (`GroupHandshakeFailure` names
  each refusal), and `Testimony::acknowledge` answers
  ([[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]],
  [[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]]).
- `launch.rs` — the owned launch value and its platform interpreters, and the
  two births, returning `Unstarted` when no kept child is handed to the caller
  ([[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]):
  `spawn`, which hands back a `Spawned<Group>` (the child, its `Group`
  ([[invariants/a-child-lands-once|a-child-lands-once]]), its opaque
  `TerminalHold` and any guest command domain),
  and the `cfg(unix)` `spawn_detached`, a double-fork whose grandchild is reparented
  to init — its pid comes back but nothing else does, so there is no handle,
  no wait, and no `Domain` comes back — shared membership never owns one (below). Unix
  lowers to `std::process::Command`: its `ChildSetup` (stderr merge, payload
  capture, limits, guest-jail entry) becomes one `pre_exec` hook, in one order,
  ahead of the pgid/fd discipline, and the command is dropped right after the
  fork, releasing child-only descriptors before the trampoline is heard;
  Windows owns the raw `CreateProcessW` boundary, including command-line/env
  rendering, explicit helper-handle allow lists, the `SECURITY_CAPABILITIES`
  attribute a confined spawn attaches (its projection's AppContainer SID and
  the per-path fs and network capability SIDs —
  [[map/core/capabilities|capabilities]]), the shared inheritance mutex above,
  suspended create → Job Object assignment → resume, and the widened
  `ChildHandle` raw process wrapper
  ([[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]]).
  `born` is the one kept-birth body for every platform, over a per-platform
  `create`: it hears the launcher, a kept envelope's payload group first, and
  lands on the child's `LeaderGroup` and a clone of the payload's handle,
  retaining the applied step, child, request and domain throughout. The child is
  held in an `Unlanded` until it lands: dropped otherwise, it kills the
  payload's handle, then the child's fresh group through
  `ChildHandle::leader_group` while the unreaped child pins it, then kills/reaps
  the child. `born` then drops the request to restore captured state and
  abandons the domain, as a fork that never happened does. `Ownership` (`Kept`, `Surrendered`, the second
  `cfg(unix)`) is the launch's lifetime intent, read by the envelope, the
  warrant, the guest jail and the command and pipeline launches. A Unix launch
  holds at most one `Launcher` (name, report, and on Linux the diagnostics file
  and whether its trampoline hands over a group); `Launcher::heard` reads the
  group, answers it, then reads the first word, for kept and detached births
  alike. `fork` releases child-only descriptors and maps
  `SpawnError`, reading an exec failure as the launcher's where there is one,
  never a payload report's errno.
  The shell joins already-started drains before reporting a failure.
  - `launch/landing.rs` — `Placement::land` builds every direct `Group` once,
    lending a tenant's terminal to the `LeaderGroup` it receives.
    `spawn_leader` returns `Spawned<()>` with an empty terminal hold: a fresh
    leader in ral's session, whose unreaped child its caller keeps.
  - `launch/envelope.rs` (Linux only) — `EnvelopedLaunch` owns its inner
    `Launch`, whose `Launcher` it fixes with the mandatory `Report` and
    diagnostics file, and its `Ownership`. `spawn` asserts a kept launch, calls
    `born` with `Step::NewLeader` and lands on `Group::Enveloped` with the
    handed-over payload handle and a restoration-only tenant hold;
    `spawn_detached` asserts a surrendered one. Direct Unix trampoline launches fix their
    `Launcher` in `Launch::trampolined`; configuration cannot add one.
  The whole stop-work flow — the
  `ReaderGone < Interrupted < Cancelled < TimedOut < Terminated < Aborted`
  order — is narrated in
  [[internals/cancellation|cancellation]].
- `domain.rs`, `domain/linux.rs` — guest command lifetime domains
  ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
  A `Session` is the engine's `ral-exec/session-<n>`, made by init and opened
  once by the Linux x86-64/aarch64 `--guest-engine <session>` role, named by
  `guest_abi::layout::ENGINE_FLAG` (`domain::install`, requiring one absolute
  path and euid 0; read by `domain::session()`). It holds the directory's
  descriptor, an in-memory leaf counter, the ledger of `Remnant`s and the
  `News` queue. `Session::admit(command)` makes `exec-<k>` by `mkdirat` on that
  descriptor and returns the `Domain`, holding the leaf's descriptor and the
  command line as typed, beside an `Admission`, the leaf's `cgroup.procs`,
  spent by the child's pre-exec write. Every later step goes through held
  descriptors, never a path: `kill` writes `cgroup.kill`; `populated` reads
  `cgroup.events`; `finish(grace)` kills, and kills again on every populated
  reading, until `populated 0` or the grace ends (`POLLPRI` only wakes the
  wait; the read is the check), then releases; `release` is one checked
  `unlinkat`, `ENOENT` counting as removed. A kill, observation or grace that
  fails leaves the leaf in the ledger as *unkilled*; a failed removal does not.
  `adopt(held)` prunes emptied remnants, finishes a leaf with no processes
  left (exited tasks may keep it populated a moment),
  and otherwise queues an `Adoption` (at most three pids with `comm`, the
  total, the streams still held) and keeps the leaf; an unreadable population
  is still adopted. `abandon` is a failed birth's rollback: a finish within
  `TEARDOWN_GRACE` whose failure is queued as `News::Failed`, as
  `queue_failure` queues one an exit or a stop outranked. `take_news` empties
  the queue for the ready boundary; `remnants` reads each remnant's
  `pids.current` into `RemnantRow`s, skipping empty ones, and never prunes.
  `Drop` only requests the kill. A failure is a `DomainFailure`:
  `Os { domain, step, cause }` over `DomainStep` (create, open, kill, observe,
  remove), or `Outlived { domain, grace_ms, pids }`. `enclosing` reads
  `/proc/self/cgroup` and names the domain this ral runs in, below `ral-exec/`
  and outside `detached`, for `detach`'s refusal. Off Linux `Domain` and
  `Session` are uninhabited enums with the same methods, so an
  `Option<Domain>` is `None` by type and callers carry no `cfg`.
- `jail.rs` — the *guest spawn jail*: uid, network, seccomp and budgets.
  Every command runs as the one unprivileged uid/gid
  `guest_abi::layout::GUEST_ID`, so tools and their caches under `HOME`
  (`/tmp/home`) agree on ownership; `ral-guest` sets Yama's `ptrace_scope` to
  3, so none attaches to another or opens its memory, though any may signal
  another or read its `environ`
  ([[internals/capability-enforcement#Guest jail|guest jail]]).
  `GuestJail` is the engine's session, the shared `detached` leaf's path and
  `JailLimits` (6 GiB memory, 1024 pids, 400% CPU), built by `jail::guest()`
  from `domain::session()`. `jail/linux.rs`'s `Entry::prepare` admits by
  `Ownership`: a kept command gets a domain of the session, its budgets
  written through `Domain::controls` and the domain abandoned if they fail; a
  surrendered one opens `ral-exec/detached`, rewrites its budgets
  idempotently, and owns no domain, so failed preparation, failed spawn and
  abandoned launch cannot kill existing survivors. A budget that cannot be
  written refuses the launch rather than run it uncapped. Init delegates the
  controllers: the cgroup2 root, `ral-exec` and each session enable
  `layout::EXEC_CONTROLLERS`, so an engine makes no cgroup but its leaves.
  `Launch::apply_guest_jail` resolves the deny-set and admits before the fork
  (`Entry::prepare`); `Entry::enter_checked`, the last step of the launch's
  one pre-exec hook, writes the pid through the `Admission`, isolates an
  offline network with loopback up, clears supplementary groups, then
  `setresgid` / `setresuid` / `NO_NEW_PRIVS`, marks descriptors above stderr
  with `close_range(CLOSE_RANGE_CLOEXEC)`, then installs the envelope's
  [[decisions/260906_seccomp-is-a-typed-deny-set|seccomp deny-set]]; it
  neither allocates nor locks, and any failure refuses launch.
  The offline-network test probes user then network namespace creation before
  checking isolation; it skips when unprivileged user namespaces are refused
  or granted without capabilities, as AppArmor can enforce.
  Descriptor marking needs Linux 5.11 and keeps std's error pipe and detach's
  handshake writable until exec; the later pgid and detach hooks run under
  the deny-set. `Launch` and an external stage carry an `Option<Domain>`
  uniformly; settlement disposes of it and `amend` folds a failure into the
  stage's ending ([[internals/pipeline-execution|pipeline-execution]]). Only a
  guest engine installs the session, and there the jail replaces the
  per-command fs/exec projection for the admitted utility and its
  descendants, while preserving offline network isolation and seccomp
  ([[internals/capability-enforcement#Guest jail|guest jail boundary]],
  [[map/core/runtime|runtime]], `docs/SPEC.md` §12.11).

  The jail refuses `socket(AF_VSOCK)` with `EPERM`; the daemon's factory
  ([[map/synod|synod]]) admits only the kernel-written `VMADDR_CID_HOST`
  peer identity as the second line behind it.

Spawning an external command is capability-checked; that in-process guard
lives in
[[map/core/capabilities|capabilities]], and the command/pipeline dispatch that
drives this plumbing in [[map/core/runtime|runtime]].
