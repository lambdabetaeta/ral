# A deny is read once

**On Linux each fs deny is read from disk once, when the launch is planned, and bwrap and Landlock both take that one reading.**

- The reading fixes the deny's mask (a directory, a device node, a symlink's target, or nothing for an absent name) and the position the name led to; the kinds are in [[internals/holding-a-deny|holding-a-deny]].
- Nothing after planning asks the disk what stands at a denied name.
- Under an unrestricted fs there is no deny to read.

## Why

A directory deny is masked by a tmpfs the sandboxed uid owns and may `chmod` open, so Landlock must admit nothing from above it. Were the two enforcers to read separately, a deny that changed kind between the reads (a file replaced by a directory) could be masked as a directory by bwrap while Landlock, having read a file, admitted the path from above: an `Execute` admission over a tmpfs the child may open, which the mask was meant to withhold. One reading makes them agree by construction, not by timing.

## Where

- `MountPlan::of` (`core/src/authority/sandbox/linux/mount_plan.rs`) reads each deny with `Deny::read` into a `Deny { name, mask, position }`, sorted by name.
- `wrapped` (`core/src/authority/sandbox/launch.rs`) calls it once and hands the same `MountPlan` to `landlock::build` and `bwrap_command`. `bwrap_argv` renders the planned masks; `landlock::build` keeps its exec ruleset out of `MountPlan::scratch`, the positions of denies planned as `DenyMask::EmptyDir`.
- Test: `linux::tests::render::bwrap_and_landlock_take_each_denys_mask_from_one_read`.

## See also

[[internals/linux-envelope|linux-envelope]], [[internals/holding-a-deny|holding-a-deny]], [[design/two-enforcers|two-enforcers]].
