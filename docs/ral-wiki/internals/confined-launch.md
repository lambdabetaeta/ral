---
verified_at_commit: b75811581
verified_at_date: 2026-12-29
anchors: [sandboxed_command, serve_warrant, Warrant, FdPlan, Landlocked, ReportReader, StartupReporter::hand_over_group, SetupStatus, Launch::born, WrappedLaunch::jailed, Launcher::heard, group_signalling]
---

# Launching a confined command

**A projection confines one external at its spawn: Unix passes a warrant and a report socket to a trampoline; Windows carries a security environment made from a list of paths into `CreateProcessW`.** The projection is per command ([[internals/capability-enforcement|capability-enforcement]]). `Command::prepare` calls `sandboxed_command` (`core/src/authority/sandbox/launch.rs`) for an admitted external or bundled child, which only describes the confinement; the spawn confines ([[internals/an-external-end-to-end|an-external-end-to-end]] owns the stages and their failures).

## One confinement point per platform

- **Linux hosts** wrap the trampoline in bwrap ([[internals/linux-envelope|linux-envelope]]). The trampoline runs the file by the real path the guard judged, as its supervised child, so a `#!` script sees that path as `$0`.
- **Linux guests** run the projected command's trampoline under the jail (`WrappedLaunch::jailed`). It enters the Landlock layer under the jail's scope and supervises the program. A command without a projection runs directly under the jail ([[internals/the-guest|the-guest]]).
- **macOS** re-execs `ral --warrant`. The warrant carries the Seatbelt profile, compiled in the parent ([[internals/seatbelt-profile|seatbelt-profile]]), and the program to become: a host file by the real path the guard judged with the user's spelling as `argv[0]`, or a bundled tool. `serve_warrant` enters Seatbelt from the profile alone, then `execve`s exactly that file.
- **Windows** has no trampoline: `confine` holds the listed places, makes the list and puts it in force as a `PathSandbox`, in which the parent's own `CreateProcessW` creates the program. The program gets a job of its own ([[internals/windows-appcontainer|windows-appcontainer]]).

## The child is handed its confinement on a descriptor

**Unix projections re-exec ral with a warrant slot and a report slot; only bwrap also names three payload stream slots.**

- **The warrant** is the `Warrant` the parent compiled, one `Datum` as JSON: the confinement to enter (the profile on macOS; the Landlock ruleset's descriptor, or none, on Linux), on Linux whether ral keeps the launch, and the image with its arguments and environment. The launcher itself is given no variable ([[invariants/no-loader-variable-reaches-a-confined-child|no-loader-variable-reaches-a-confined-child]]). A damaged one is refused at its path. `Warrant::confine` is the only road to the program: it runs only after confinement is entered and every other descriptor swept, and then takes on the program's environment.
- **No other process can write it.** On Linux it is a sealed memfd, because a same-uid process may reopen any descriptor through `/proc` and a sealed copy is as read-only as ours; the parent reads it back once sealed. macOS has no `/proc`, so it is the read end of a socketpair filled and closed before the child exists. The child refuses an unsealed memfd, a non-socket and a warrant over its size cap.
- **Every descriptor crosses at the number it was lent at** (`FdSlot`, from 98 up): bwrap's `--args`, the warrant, the Landlock ruleset, ral's pin, the seccomp programs, the mount handles. A `FdPlan` lifts each to a free number in the parent and its `pre_exec` hook clears close-on-exec; each number is named as data, in bwrap's options, in the warrant, in argv. Once confined the child closes every descriptor above stderr but the report's, and marks that close-on-exec, so the program inherits none.
- **On Linux the trampoline is ral's boot pin, execed by descriptor.** On a host bwrap invokes it as `/proc/self/fd/<t> --warrant <w> <r> <in> <out> <err>`; in a guest the jail execs it with only the warrant and report slots. The guest trampoline inherits standard streams.
- **The payload and its wrapper have separate streams.** The resolved standard descriptors are saved in reserved slots after stdio setup and before the session's limits can lower `RLIMIT_NOFILE` beneath them (`WrapperStdio::capture`). bwrap gets independent null input and output and a diagnostics stderr; only the trampoline installs the payload's at 0–2, before its sweep. The parent releases its copies right after the fork, so early EOF or `EPIPE` does not wait for bwrap to exit. A selected stdout tty is the exception: bwrap needs it to bind `/dev/console`, so the payload shares it and no early release is promised.
- **A terminal among the streams is the program's private one**, and the trampoline leads a session on it before it enters its confinement or hands its group over (`take_terminal`) ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]).
- **The trampoline pins and opens nothing before it is confined** (`serve_warrant` precedes `sandbox::pin`).

## The report

**The parent believes only what the report says.** The report is a socketpair whose reader the parent keeps and whose writer only the trampoline holds ([[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]). A record is a tag byte and its payload, each written once, in this order:

- `refused(message)`: the warrant could not be received or its confinement entered, or ral's own step failed before the program began; nothing ran. The message is a rendered failure, length-prefixed and cut to `u16::MAX` bytes.
- `unstarted(errno)`: the program's own `execve` failed.
- `group` (Linux, a kept launch): the payload's group, as a pidfd riding the tag as `SCM_RIGHTS`; the parent answers one `ACK` byte.
- `started(pid)` and `ended(status)`, a supervisor's: the program runs, under this pid; the program ended so.

`group` precedes `started`; `refused` or `unstarted` takes the place of `started`; `ended` follows it. EOF before any record means *started* on macOS, where the close-on-exec writer of a trampoline that becomes the program closes at the `execve`, and on Linux means the wrapper died, which is a refusal ([[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]). The parent's wait for the first word polls the run's scope ([[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]]), and the reaper amends the ending from the report ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).

On Linux, the supervisor reads a separate child setup status: `Ready` for a complete zero word, `Failed` for a complete errno, and `Silent` when no complete word arrived.

## Becoming or supervising

- **On macOS the trampoline becomes a program that has no terminal:** a host file is `execve`d in place and keeps the child's pid and exact wait status; a bundled tool runs in place once the report is dropped.
- **On Linux, and on macOS where the program has a private terminal, it supervises and never `execve`s** ([[invariants/a-supervisor-never-execs|a-supervisor-never-execs]]): it spawns the host file or forks the bundled tool, says `started`, waits, and says `ended` with the exact status.
- **The warrant says whether ral keeps the launch** (`kept` or `surrendered`, Linux only). A `detach` launch is surrendered: it hands over nothing and survives ral.

## The payload's group (Linux)

**The payload group is separate from the caller's group.** A bwrap monitor clones a process that starts a new session, then forks the payload as namespace init or becomes it if there is no pid namespace. A projected guest launch starts its trampoline directly as a fresh group leader. Signals to the payload target that group, not bwrap's monitor or the guest trampoline by pid.

- **The group is handed over by identity, never by number.** Under bwrap its leader need not be ral's child. A kept launch's trampoline, once confined and swept and with its signal handlers installed, opens a pidfd on its own group's leader (`StartupReporter::hand_over_group`), sends it as `group`, and starts nothing until ral answers `ACK`. The parent admits the descriptor only if it can signal a group (`ReportReader::group`) and holds it as a `GroupHandle` before it answers; every later signal is `pidfd_send_signal` with `PIDFD_SIGNAL_PROCESS_GROUP` ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]]).
- **A kept launch needs Linux 6.9.** `group_signalling` probes once per process whether a pidfd signals a group and refuses every kept confined launch where it does not; there is no numeric fallback. A `detach` launch needs none.
- **A failed birth kills the group it holds** ([[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]): after the handover, a refusal, a wrapper that died or a stop kills the payload's group, then the monitor's, and only then reaps the monitor. Before it there is no program to kill.
- **A wrapped launch owns its placement.** A kept `WrappedLaunch` calls `Launch::born` with `Step::NewLeader` and lands on `Group::Wrapped`; a surrendered one is spawned detached. A pipeline collector tracks the payload group separately from its own group ([[internals/pipeline-execution|pipeline-execution]]).

## Failing closed

- **On Linux the parent decides everything.** It probes Landlock once; `landlock::build` refuses every launch if the probe failed, refuses an exec restriction where Landlock is absent, and admits each rule by a handle opened without following symlinks. The child probes nothing: it takes the ruleset from its slot, adds `Refer` on its own root when promised and enters it; a promised ruleset that never arrived refuses the launch.
- **A sandboxed launch needs ral's own pin** (`reexec::own`, fixed at boot). On Linux it is execed by descriptor, so the trampoline is the boot inode whatever holds its name now, and a build swapped in mid-session runs under the parent that pinned the old one; a filesystem that cannot exec an unlinked file (virtiofs) fails that launch instead. macOS execs the pin by name and re-verifies it first (`Pinned::verify`). No policy admits ral's image on its own account ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]).
- **The pinned inode's residual:** a second hard link to it elsewhere on the host, or another mount of its filesystem, is a writable name the read-only bind does not cover ([[design/sandbox-limits|sandbox-limits]]).
- **A launch whose confinement cannot be installed is refused,** and the refusal says the sandbox is why (`LaunchFailure::Unavailable`): a host with no bwrap, a kept launch on a kernel without group pidfd signalling, a launcher that fails to exec, a wrapper that ends before its trampoline reports (`vanished`, with bwrap's stderr). A launch holds at most one `Launcher`, which fixes who is blamed when it cannot start, and `Launcher::heard` is the one reading of a first word; blame is not re-derived from the shell's state.

Bundled coreutils and rg take the same branch as an external file.

## See also

[[internals/an-external-end-to-end|an-external-end-to-end]], [[internals/the-guest|the-guest]], [[map/core/sandbox|sandbox]], [[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]].
