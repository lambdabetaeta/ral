# A process group is its owner's to signal

**A collector signals or kills a process group only through a handle it owns;
every other child is addressed by pid.** Where a child *landed* is its `Group`:
`Owns`, Linux-only `Enveloped(GroupHandle)`, `Joins(Membership)` or `Shares`
(`core/src/process/group.rs`). A collector's authority over a group is its
`owned: Option<GroupHandle>`, minted from that landing and from nothing else.
This page is the one home of what each landing means. That a landing is decided
once is [[invariants/a-child-lands-once|a-child-lands-once]]; that a handle
reaches the group it names and no other is
[[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]].

- **`Owns`**: a group of the collector's own, led by the child (a lone
  command) or by the pipeline's anchor. It carries no handle: the collector
  mints one from the leader's watch (`GroupHandle::led_by` over the stage's, or
  `PipelineGroup::owned` over the anchor's; on Windows the leader's Job) and
  signals and kills the group whole.
- **`Enveloped(handle)`**: a confining envelope's payload's group, which the
  envelope's session keeps apart from every group ral addresses. The handle is
  the pidfd its trampoline handed over. A lone command's collector owns it; a
  pipeline stage keeps it as its own payload. Either way it is signalled and
  killed whole, and it is what a claim reads to know that the launch ran behind
  an envelope (`Group::enveloped`).
- **`Joins(membership)`**: a stage's group, as a nested pipeline joins it. The
  group is the stage owner's: the collector addresses its externals by pid, and
  `Group::owes`, through `Membership::owes`, decides what its collector may
  signal: a cause only when it is stronger than the stage scope already holds.
  On Unix a membership holds the group's label, which `setpgid` needs and which
  signals nothing; on Windows it holds the group's handle, which joining the
  Job needs. The `Membership` rides the `Placement::Join` that
  `Placement::land` turns into `Group::Joins` after the platform applies its
  step.
- **`Shares`**: ral's own group. The child is addressed by pid, never as a
  group, and gets Ctrl-C once, the terminal's, and never again by pid: `owes`
  is every cause but `Interrupted`.

**Why.** A group has one owner who delivers every cause the group holds to all
of it at once, so a second delivery from a member is a second interrupt, and a
signal to a group one does not own reaches processes outside one's scope. ral's
own group contains ral, so signalling it whole would end the shell itself.

Held by `CollectState::lone` and `PipelineGroup::owned`, which mint the owned
handle, and by `Group::owes` and `CollectState::addresses`, which build every
address from it (`core/src/shell/exec/pipeline/collect.rs`). An `Address` is a
`&GroupHandle` or a `&Watch`, never a number. `addresses` yields the owned group
if there is one, else each external by pid, and, beside either, every stage's
own payload handle, which no signal to the collector's group reaches.
`Started::register` takes that payload handle from its caller: a lone command
registers none, its payload being the collector's owned handle, so structure
alone keeps a group from being signalled twice.

See [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]],
[[internals/pipeline-execution|pipeline-execution]],
[[internals/cancellation|cancellation]] and
[[design/pipelines|pipelines]].
