# A process limit binds before the child runs

**A grant's process budget is part of the launch, applied where the child is born, and a budget that cannot be set refuses the launch.**

`Command::prepare` asks for it behind one gate, a shell with active capabilities, through `Launch::limit_resources`; nothing is applied to the child afterwards.

- **macOS:** the launch's one pre-exec hook sets `RLIMIT_NPROC`, soft and hard, to `b - b/8`, where `b` is the least of `kern.maxprocperuid` and the inherited soft and hard limits, read in the parent. No processes are counted and nothing is kept: the bound leaves the rest of the computer room and does not ration the command, and each nested launch keeps a further reserve. It is never above an inherited limit, so setting it needs no privilege. The grant's limit is applied after the session's soft ceilings and so wins. A ceiling that cannot be read, or is negative, refuses the launch at build. After status 128 a hint states the limit and its three bounds; the status can accompany a refused fork but proves none.
- **Windows:** `set_active_process_limit` caps the Job Object (the group's, or one made for the child alone) while the child is suspended, before it enters the job and resumes. The limit word is read-modified-written under a process-wide lock, since an unlocked write could strip `KILL_ON_JOB_CLOSE` from a group's job.
- **Linux:** a grant sets no process budget; `limit_resources` there only turns core dumps off. Under a synod guest the jail writes `pids.max` into the command's cgroup, and a limit file that cannot be written refuses the launch ([[internals/the-guest|the-guest]]).
- **Refusal:** a budget that cannot be set is `LaunchFailure::Budget(BudgetFailure::{ReadCeiling, InvalidCeiling, SetBudget})`, worded "refusing to start the command without a process budget"; the command does not run.

## Why

A limit applied after the spawn leaves a window in which the child runs uncapped, and needs a second code path per platform to close it, each with its own failure to handle. A limit that is part of the launch is applied by the code that makes the child, and a failure to apply it is the launch's failure, so a command never runs while claiming a budget it does not have.

## Where

- `Launch::limit_resources` and `ACTIVE_PROCESS_CAP` in `core/src/process/limits.rs`; the fork brake in `limits/fork_brake.rs`; `set_active_process_limit` in `core/src/process/group/windows.rs`; the refusal in `core/src/fact/error/launch.rs`.
- Pinned on every Unix by `the_limit_is_seven_eighths_of_the_least_bound` (`limits/fork_brake.rs`), the formula; on macOS by `a_limited_child_holds_the_limit_as_soft_and_hard` and `an_exhausted_child_cannot_fork_but_the_parent_still_can` (same file); on every Unix the grant's precedence over session limits by `grant_limits_win_even_when_configured_before_session_limits` (`core/src/process/launch.rs`). No test pins the Windows cap or the refusal.

## See also

[[design/two-enforcers|two-enforcers]], [[invariants/a-child-lands-once|a-child-lands-once]], [[internals/an-external-end-to-end|an-external-end-to-end]].
