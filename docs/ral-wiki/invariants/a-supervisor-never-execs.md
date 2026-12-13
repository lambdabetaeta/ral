# A supervisor never execs

**The Linux trampoline is a supervisor, so it never becomes anything: it
spawns the program, or forks the bundled tool, waits, and reports.** A process
that execs has no later, and the report's last record, `ended`, is written
after the program's end. The code is
`core/src/authority/sandbox/warrant/trampoline.rs` (`Confined::run`, one per
platform; `start_file`, `start_tool` and `supervise`). This page is the one home
of the supervisor and of the `SIGSEGV` example below.

- **Before the spawn**, `outlive_group_signals` gives each of `SIGINT`,
  `SIGTERM`, `SIGHUP` and `SIGQUIT` a no-op handler, so the supervisor survives
  a signal sent to the payload's whole group and can still report. A signal
  that was inherited as ignored (`SIG_IGN`) is kept ignored: the program
  inherits the user's choice, not ral's. A caught disposition resets to the
  default at the program's `execve`. A kept launch's supervisor then hands
  ral its group and waits for the answer before it spawns anything, so it
  outlives any grace signal sent once ral holds that group
  ([[invariants/a-launchs-report-is-the-trampolines-alone|the `group` record]]).
- **The program dies with its supervisor.** The spawned program's pre-exec, and
  the forked tool child, each set `PR_SET_PDEATHSIG(SIGKILL)` and then check
  `getppid` against the supervisor's pid (`die_with`): a supervisor already
  gone before the `prctl` leaves no death signal to hear, and the check turns
  that into a failure instead of an orphan. The failure is ral's own: the child
  tells it on a close-on-exec pipe, and the supervisor reports `refused`, never
  `unstarted`, which is the file's `execve` alone
  ([[invariants/a-launchs-report-is-the-trampolines-alone|the report's records]]).
- **The supervisor sets no death signal of its own, and bwrap's tie to ral
  is weaker than it looks.** A launch the session keeps passes bwrap
  `--die-with-parent`, i.e. a `PR_SET_PDEATHSIG(SIGKILL)` that bwrap arms in
  each process of its chain, the supervisor last, each only after its own
  fork and setup. Three things follow:
  - it fires when the parent *thread* exits: the monitor's when the ral
    thread that spawned bwrap exits, not when ral does;
  - bwrap never checks `getppid`, so a parent that dies before a link is
    armed leaves that link untied;
  - it reaches what the program forked only through a PID namespace, whose
    init's death kills every member. Without one it ends the supervisor, the
    program follows by its own death signal, and the program's children
    survive.

  A surrendered (`detach`) launch passes no tie, deliberately: the survivor
  must outlive ral
  ([[related/process-lifetime-domains|process-lifetime-domains]]). The
  supervisor outlives every signal sent to the payload's group but `SIGKILL`.
- **`SIGPIPE` is ignored before the supervisor writes**, so a vanished reader
  (a detached launch whose parent is gone) is a failed write, never a death.
  A write that fails finds nobody to tell and is dropped. The report's end is
  typed to match: `Witness::started` yields a `Running`, whose `ended` is the
  only way to write `ended`, so no path says an end before a start.
- **It reports the exact wait status**, `ended`, and exits with the program's
  code, or `128 + n` for a death by signal `n`. A confined `SIGSEGV` is
  therefore `signaled 11` and an `exit 139` is `exited 139`.
- **A bundled tool is forked, not run in-process.** A tool may itself `execve`
  (`env`), which would close the report untold. The forked tool child begins as
  a spawned program does: it resets the caught dispositions to their defaults,
  clears the signal mask, sets `PDEATHSIG`, and has closed its copy of the
  report (`tool_child`); the tool's own entry, `uutils::serve`, restores
  `SIGPIPE`. It is silent, and tells the supervisor whether it began, one
  word on a close-on-exec pipe, before it runs the tool: the supervisor says
  `started` only after that word, and a child that cannot begin is `refused`
  with its errno, never a tool that `exited 126`. Having spoken, it closes its
  end of the pipe: close-on-exec fires only at an `execve`, which a forked tool
  never makes, so the tool holds stdio and nothing else, as a spawned program
  does. It never returns into the supervisor's frames, by a panic either.
- **The trampoline is single-threaded up to that fork.** Its warrant role starts
  no thread, so the forked child may run anything. Landlock's `restrict_self`
  is called without `TSYNC` and so binds only the calling thread; it confines
  the whole process only because no second thread exists.

**Why.** Under the envelope, bwrap folds the payload's death into an exit
status, `128 + n` for a signal, which cannot tell `signaled 11` from `exit 139`.
Only a process that waits for the program can say what happened to it, and it
can say so only if it outlives the program, outlives the group's signals, and
cannot be inherited by it. macOS keeps `execve` in place: there the program
keeps the trampoline's pid and its wait status is exact. The choice is
[[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]].

See [[internals/confined-launch|confined-launch]],
[[internals/linux-envelope|linux-envelope]] and
[[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]].
