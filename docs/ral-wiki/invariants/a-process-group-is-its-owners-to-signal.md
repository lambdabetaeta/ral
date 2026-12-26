# A process group is its owner's to signal

**A collector signals a process group only through a group handle it owns, minted from the child's landing; every other child is addressed by pid, with the group that it leads if it has come to lead one.**

A child's landing is one of four `Group`s: its own, a confining envelope's payload group, a pipeline's it joined, or ral's own. Only the first two give the collector a handle; a joined group is its owner's, and ral's own group is never signalled whole.

## Why

- A group has one owner, who delivers every cause the group holds to all of it at once; a second delivery from a member is a second interrupt.
- A signal to a group one does not own reaches processes outside one's scope.
- A child is ral's until it is reaped, wherever it goes: one that left the group it was placed in (`timeout`, `setpgid`) hears nothing sent there, so it is signalled beside the group. Its unreaped pid is the witness of the group it leads.
- ral's own group contains ral, so signalling it whole would end the shell.

## Where

- `CollectState::addresses` builds every address a collector signals (`core/src/shell/exec/pipeline/collect.rs`). An `Address` is a group handle or a watch, never a number. It yields the owned group if there is one, else each external by pid, and beside either every live stage's own payload group. Signal and kill go also to every live child that has left its group (`CollectState::strayed`), with the group that it leads (`Watch::signal`). The group that a torn-down child made is killed once more as the child is filed (`StageHandle::file_external_end`), since the child can die before it or have left it.
- `CollectState::lone` and `PipelineGroup::owned` mint the owned handle; `Group::must_signal` decides what a collector may deliver to a joined group.
- Pinned by `a_members_waiter_signals_only_what_its_owner_does_not_deliver`, `a_stopped_member_of_a_childs_group_hears_its_grace_signal_and_dies_with_it` and `a_stage_that_left_the_group_is_killed_with_the_group_it_leads` (`core/src/shell/exec/pipeline/collect/tests.rs`) and `a_group_signal_reaches_a_stage_member_once` (`core/src/shell/exec/pipeline.rs`).

## See also

[[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[internals/pipeline-execution|pipeline-execution]], [[internals/cancellation|cancellation]].
