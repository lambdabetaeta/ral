# A deny is read once

**On Linux each fs deny is read from disk once, when the launch is planned, and bwrap and Landlock both take that one reading.**

- The reading fixes the deny's mask (a directory, a device node, a symlink's target, or nothing for an absent name) and the position the name led to; the kinds are in [[internals/holding-a-deny|holding-a-deny]].
- The reading tells what is absent from what cannot be seen. A folder on the way that this user may not search refuses the launch, naming the folder, if a program of the grant could open it: the folder is the user's own, and programs may write there (`RenderedLists::writes`: a written place holds it, and no denial of either kind does). If none could, what is in it needs no mask and no pin. Any other failure to look refuses too. The folder was closed after the grant was made, as one closed before refuses the grant ([[internals/path-judgment|path-judgment]]).
- Nothing after planning asks the disk what stands at a denied name.
- Under an unrestricted fs there is no deny to read.

## Why

A directory deny is masked by a tmpfs the sandboxed uid owns and may `chmod` open, so Landlock must admit nothing from above it. Were the two enforcers to read separately, a deny that changed kind between the reads (a file replaced by a directory) could be masked as a directory by bwrap while Landlock, having read a file, admitted the path from above: an `Execute` admission over a tmpfs the child may open, which the mask was meant to withhold. One reading makes them agree by construction, not by timing.

## Where

- `MountPlan::of` (`core/src/authority/sandbox/linux/mount_plan.rs`) walks each deny once, and makes of it a mask (`Deny { name, mask, position }`) or, where only writing is denied, a read-only bind.
- `path::standing` (`core/src/path/handle/resolve.rs`) answers `Object`, `Absent` or `Closed`, and `denied_at` in `mount_plan.rs` decides what a closed folder means.
- `wrapped` (`core/src/authority/sandbox/launch.rs`) calls it once and hands the same `MountPlan` to `landlock::build` and `bwrap_command`. `bwrap_argv` renders the planned masks; `landlock::build` keeps its exec ruleset out of `MountPlan::scratch`, the positions of denies planned as `DenyMask::EmptyDir`.
- Tests: `linux::tests::render::bwrap_and_landlock_take_each_denys_mask_from_one_read`, `linux::tests::pin::a_denial_in_a_folder_that_a_command_closed_refuses_the_next_launch`, `linux::tests::pin::a_denial_in_another_users_closed_folder_stops_no_launch`, `linux::tests::pin::a_denial_in_a_closed_folder_that_is_denied_stops_no_launch`.

## See also

[[internals/linux-envelope|linux-envelope]], [[internals/holding-a-deny|holding-a-deny]], [[design/two-enforcers|two-enforcers]].
