# A child is placed before it runs

**A child joins its process group or job before any of its own code runs.** A placement made after the child could fork would leave descendants outside the group, and every teardown that addresses the group as a whole would miss them.

## Why

A kill, a cancellation and a terminal handoff all address a group or job, not a pid. They are sound only if the group contains everything the child ever starts, so membership is a property of the creation, not a repair after it.

## Where

- **Unix.** `Step::apply` (`core/src/process/group/unix.rs`) runs `setpgid` or `setsid` inside the spawn's `pre_exec` hook, before `execve`, and a failure there fails the spawn. The parent mirrors `setpgid` so the placement holds whichever side wins the race.
- **Windows.** A child that a Job Object must hold is created `CREATE_SUSPENDED`, assigned with `AssignProcessToJobObject` and only then resumed with `ResumeThread`; failure at either step kills it (`Created::enter`, `core/src/process/launch/windows.rs`).
- Pinned for the placement's outcome by `placement_lands_the_group_its_step_implies` (`core/src/process/launch/landing.rs`). The ordering itself is structural, in `pre_exec` and in the suspended creation, not separately tested.

## See also

[[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]], [[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]].
