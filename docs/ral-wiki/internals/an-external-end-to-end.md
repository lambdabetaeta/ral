---
verified_at_commit: 70b8311d3
verified_at_date: 2026-12-25
anchors: [Command::called_with, Command::prepare, Prepared::start, Prepared::detach, Program::unstarted, Program::exec_error, ending, exit_error, StartFailure::settle, Launch::born, ChildSetup::install, Placement::land, Denials::begin]
---

# An external, end to end

**An external runs in three stages (prepare, start, ending) and each stage has exactly one place where its failures become the run's error, with blame decided by where the failure arose, never by `errno`.** What the operation means is [[design/exec|exec]]; what a confined launch adds is [[internals/confined-launch|confined-launch]].

| stage | entry | it does | its failures leave through |
|---|---|---|---|
| prepare | `Command::called_with`, then `Command::prepare` | judges the lookup and argv before the call's redirects open, then builds the launch with its image, interpreter, environment and confinement | the refusal of the call, or of its building |
| start | `Prepared::start`, `Prepared::detach` | connects the streams, spawns under the run's scope | `Program::unstarted`, the one conversion of `Unstarted` |
| ending | `ending` | reads the child's end: a death by a signal of a cause in force is that cause's stop, any other failure a process failure | `exit_error` |

A fourth place that raises is a defect. A lone command, a direct pipeline stage and a detached command share preparation and failure interpretation; a detached one returns no kept child.

## Prepare describes, start acts

- **Building waits on nothing a stop must end**, so preparation can only be refused. Two things in it touch the world: a guest command's domain, a cgroup leaf whose `Drop` requests its kill if the built launch is dropped, and Linux's bwrap host probe, which runs once per process.
- **Every step that can be stopped runs in the spawn**, under the scope `start` hands it. On Unix the scope is read once before the fork, and every wait for the trampoline's words polls it; on Windows it is read before the confinement stamps and again before `CreateProcessW`. A launch is spent by its spawn, which takes it by value.
- **The child's own steps are data until the fork.** `ChildSetup::install` registers them as one hook in one order. The descriptor handoff runs first; then the stderr merge, the payload stream capture (Linux envelope), the session's limits (soft ceiling only), the grant's limits (soft and hard, so they win) and the guest jail's entry. The jail marks inherited descriptors only when it execs the program directly, leaving descriptor handling to a launcher. Then come placement, signal reset, the caller's own hook and, last, the readiness mark ([[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]]). Linux sets no process limit outside the guest jail; macOS limits forks in this hook; Windows sets the Job Object's before the child resumes.

## How a start fails

**`Unstarted` says whose failure it was.** Its three cases, and why none is read from an `errno`, are [[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]; `Program::unstarted` passes `Refused` and `Stopped` through and sends `Program` to `Program::exec_error`.

- **`Program`** becomes the process failure the head's probe would have reported, classified below.
- **`Refused`** keeps a typed `LaunchFailure`: the failed preparation step, the launcher or confinement operation, the trampoline's refusal, with the OS error as evidence. Its text blames no program.
- **`Stopped`** is the run's stop, seen before the child exists or while the trampoline's words are awaited ([[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]]).

### A discarded child is settled in one order

**Whatever refuses a birth leaves no child running, and the request is released last** ([[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]).

- `Launch::born` creates the child, hears the trampoline (a kept Linux trampoline's payload group first, [[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]]) and lands it ([[invariants/a-child-lands-once|a-child-lands-once]]).
- Until the landing completes the child is held unlanded. If it never lands, the payload's group is killed, then the child's own fresh group while its unreaped leader pins the id, then the child is killed and reaped.
- Only then is the request dropped, which restores captured terminal state, and the guest command's domain abandoned: killed within the grace and removed. `detach` leaves its survivor: it is never killed.

### The terminal handoff

**The terminal is lent to a group whose leader is ral's unreaped child, and before that child's program runs** ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

- The owner decision (`Shell::group_owner`) gathers stage membership or the session's permit once. `Placement::command` turns it into `Join`, `Tenant`, `Inherit` or `NewSession`, and `Placement::input` fixes whether terminal stdin is readable before the source is wired.
- A permit is captured before the spawn, because the child holds the terminal once it is born.
- A direct tenant takes the foreground itself, as the last step but the exec marker (`Step::Foreground`); an `execve` that then fails drops the snapshot, which gives the foreground back. A trampoline is not yet the program, so `Placement::land` lends to it after its report is heard, borrowing the leader's pin so no number stands in for it. A Linux envelope's payload lands in a session of its own, so its group can hold no terminal of ral's. Where one is lent it, it runs as a pipeline of one stage (`pipeline::run_alone`): the anchor holds the terminal and hears the keys, and the program reads the terminal by its stdin.
- A pipeline captures before spawning its anchor and lends once the anchor reports readiness. Success selects readable input for every stage, and no permit withheld input. A refusal refuses the pipeline with the tenant's own refusal (`handover_refused`), restored at once because only the anchor exists ([[design/exec|exec]]).
- **A refused handoff may follow effects.** It is `Unstarted::Refused` naming the operation and the OS error; the command may already have written output. It is settled in the order above, with the saved state released after the child is reaped.
- **A failed start owns the drains it already started.** `Prepared::start` returns a `StartFailure` carrying the reason and those drains. A lone run settles them before propagating the reason. A pipeline first rolls back its owner and joins, then settles them, so a surviving descendant never holds a join open. No kill callback retains a reaped group id.

## Which failure reads as what

**The spawn's `errno` says what the OS found; the image says what that means.** Two probes see a program, and each leaves one reading.

- **The probe, before any process exists** (`Command::lookup`). Absence, and a non-directory path component, is `not-found`. At a path head a directory is `not-runnable … directory` and any other present non-program `not-executable`. At a `PATH` candidate only a regular file lacking an execute bit counts; every other non-program is passed over as absent. Any execute bit counts, whoever owns it. A walk refused by permission is `permission-denied`; any other walk failure is `io` with the OS's words. Failing every candidate, the first that was not absent speaks, else `not-found`.
- **The grant judges first.** A refused head is a typed `denied` failure, not a process failure, and a refusal precedes absence, so a denied path that names nothing is still denied.
- **The spawn** (`Program::exec_error`) reads the program's own `execve` error against the image. `ENOENT` for a file still at its real path is `missing-interpreter`, naming the `#!` interpreter read when the launch was built; for a bundled tool or a vanished file it is `not-found`. `EACCES` is `permission-denied`; anything else is `io`.
- **A confined script whose interpreter the launch's own projection hides is `permission-denied` with a hint**, whatever `errno` the kernel chose (Seatbelt refuses with `EACCES`, bwrap hides the file as `ENOENT`). The hint comes from this launch's projection, asked only after the start has failed: an exclusion first, then a missing exec allowance, then a missing read. A projected guest command uses the same interpreter hint. Without a projection there is no interpreter hint and a hidden interpreter reads as missing.
- **ral's own refusals are never any of these.** A host without `bwrap`, a Job Object that will not take the child, a `.bat` or `.cmd` image, a NUL in an argument or a refused handoff is a typed `launch` failure.
- **The path-as-text hint** is offered at dispatch, only to a path head given no arguments that was refused or named a directory or plain file.

## Hints on a confined failure

**`ending` passes the failure itself to `exit_error`, never its rendering.** On macOS, `Denials` keeps the program's pid and the instant just before spawn for the bounded [[internals/seatbelt-profile|Seatbelt report]]. Without a report, exit 128 gets the fork-limit hint. On Linux x86-64 and aarch64 the hint uses the ending alone: `SIGSYS` or exit 159 prompts a list of what the deny-set kills, not an attribution to a particular call. An unconfined child gets neither hint. A death by signal is not reported as a numeric exit.

See also [[design/failure|failure]], [[design/endings|endings]], [[internals/cancellation|cancellation]], [[internals/exec-judgment|exec-judgment]], [[map/core/process|process]].
