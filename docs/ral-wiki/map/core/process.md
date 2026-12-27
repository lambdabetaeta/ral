---
generated_at_commit: 1a05dbbd7
generated_at_date: 2026-12-26
covers_paths: [core/src/process/, core/src/process.rs]
---

# Map: core / process

**`process/` launches, groups, reaps, jails and cancels children; this page points at its files.** `process.rs` re-exports the API. The flows through these files are [[internals/an-external-end-to-end|an-external-end-to-end]], [[internals/cancellation|cancellation]] and [[internals/confined-launch|confined-launch]]; the byte side is [[map/core/io|io]].

## Launch and birth

- `launch.rs` — `Launch`, the owned launch value. `spawn_detached` (Unix) returns a `Survivor`. `Ownership` is `Kept` or `Surrendered`. `born` creates kept children; `handover_refused` reports a refused terminal loan.
  - `launch/landing.rs` — `Launch::spawn` returns `Spawned<Group>`; `Placement::land` computes the child's group once ([[invariants/a-child-lands-once|a-child-lands-once]]).
  - `launch/wrapper.rs` (Linux) — `WrappedLaunch` (including `jailed`) and `WrapperStdio`, the wrapped payload's launch and standard streams ([[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]]).
  - `launch/setup.rs` — the pre-exec hook's parent-owned context.
  - `launch/windows.rs` and `launch/windows_args.rs` (Windows) — the raw `CreateProcessW` boundary; the launch carries a `ContainerToken` and mints none ([[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]]).
- `fork.rs` (Unix) — a bare `fork` for a child that runs ral's own code, `reap`, and `resume_stopped`.
- `spawn_lock.rs` — platform spawn locks and `cloexec_pipe`, `cloexec_socketpair`; `spawn` wraps `Command::spawn`. `wait`, `output` and `status` resume stopped children on Unix ([[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]], [[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]).
- `report.rs` (Unix) — the launch report socket: `StartupReporter` and `ExitReporter` write from the trampoline; `ReportReader` reads in the parent ([[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]], [[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]]).
- `limits.rs`, `limits/fork_brake.rs` — a grant's child budget, applied before the child runs ([[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]]).
- `jail.rs`, `jail/linux.rs` — the guest spawn jail: `GuestJail`, `JailLimits` (6 GiB memory, 1024 pids, 400% CPU), `Network` (`Shared`, `Isolated`), `Identity` (`Work`, or `Root` for an install, [[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]), `Entry::enter_steps` and `enter_layer`; it takes the network and the compiled deny-set as values and names no `authority` path; entered in the launch's one pre-exec hook ([[internals/the-guest|the-guest]], [[invariants/core-is-layered|core-is-layered]]).
- `landlock.rs` (Linux) — `Ruleset`, `Rights`, `Scoped`: allocation-free UAPI shared by the jail and projection.
- `seccomp.rs` (Linux x86-64 and aarch64) — `Programs`, the compiled BPF stack the jail installs; `authority` compiles it ([[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]]).
- `root.rs` (Linux) — `shed`, `regain`, `as_root`: a guest engine's root, kept as its saved uid alone ([[internals/the-guest|the-guest]]).
- `seal.rs` — `seal` makes this process non-dumpable on Linux: exarch, a place's keeper and every socket engine ([[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]]).
- `domain.rs`, `domain/linux.rs` — guest command lifetime domains, one cgroup per launch: `Session` owns each `RetainedCgroup` with its `RetentionReason`, queues `CgroupNotice`s, and exposes probe rows as `RetainedCgroupRow` ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]], [[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

## Groups, children and reaping

- `group.rs`, `group/` — `Pgid` (a label that signals nothing), `GroupHandle` and `LeaderGroup` (the capabilities that signal), `Group` (`Wrapped` holds the payload group), `Membership`, `Placement`. `group/pidfd.rs` (Linux) holds a payload group by pidfd; `group/windows.rs` is a Job Object; `group/unix.rs` is the `pre_exec` placement ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]).
- `child.rs` — `ChildHandle` and `into_watch`, the one road to the reaper ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).
- `reaper.rs`, `reaper/unix.rs`, `reaper/windows.rs` — the process-wide watcher and `Watch`; the Windows watch waits on the child's own process handle, and the Unix reaper aborts the process if its wake pipe fails ([[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]], [[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]], [[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]]).
- `outcome.rs` — `Signal` and `WaitOutcome`; `cancelled_by` names the cause a death carries ([[invariants/a-death-is-a-cancellation-only-by-its-causes-signal|a-death-is-a-cancellation-only-by-its-causes-signal]]).

## Cancellation and signals

- `cancel.rs` — `Scope`, `ScopeNode`, `SessionScope`, `CancelCause`, `Cancellation`, `forward_ambient`; the waits, `wait_ended` and the count of endings (`note_ending`, `endings`, `sleep_past`). Constants: `POLL_SLICE` 10 ms, `TEARDOWN_GRACE` 500 ms, `DEFAULT_CLEANUP_GRACE` 5 s ([[invariants/cancellation-is-monotone|cancellation-is-monotone]]).
- `signal.rs`, `signal/unix.rs`, `signal/windows.rs` — platform handlers that only raise ambient causes, the escalation ladder, and `signal_before_kill`, `signals_of` ([[internals/signals-and-gestures|signals-and-gestures]], [[invariants/a-signal-only-raises-a-cause|a-signal-only-raises-a-cause]]).
- `deadline.rs` — one daemon over a heap of armed deadlines: `arm_lifetime`, `arm_callback`, `Deadline`.
- `first_failure.rs` — `FirstFailure<T>` latches once and cancels a bound `ScopeNode` (`bind`) or `SessionScope` (`bind_root`).

## Terminal

- `terminal.rs`, `terminal/` — `terminal/lease.rs` (`TerminalLease`, `TerminalPermit`, public `TerminalAccess`), `terminal/job_control.rs` (`GroupOwner`, `Placement::command` and `input`), `terminal/loan.rs` and `loan/` (`TerminalSnapshot`, `TerminalGuard`), `terminal/private.rs` (Unix: `Relay`, the thread that carries a private terminal's bytes, [[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]), `terminal/keys.rs` (`KeyWatcher`, mapping reports through `terminal_cancel_cause`) ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]], [[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]]).

## Sites

- `site.rs` — the declared launch, wait and jail syscall sites ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).
