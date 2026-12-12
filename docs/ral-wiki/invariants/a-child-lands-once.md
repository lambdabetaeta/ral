# A child lands once

**Placement is requested once; the birth applies its step, and one completion
builds the landing carried to every later reader.** `Placement::land`
(`core/src/process/launch/landing.rs`) derives every ordinary direct `Group`.
Platform code applies `Step` and registers platform resources, but builds no
`Group`. What each landing lets a collector signal is
[[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]].

- **Requested placement is one decision.** `Shell::group_owner` supplies stage
  membership or session permission and interactivity. `Placement::command`
  selects `Join`, `Tenant`, `Inherit` or `NewSession`; `Placement::input`
  determines terminal stdin from the request. A pipeline selects its input
  once from its anchor handoff result and stores it for every stage.
- **The direct landing follows that request.** `Inherit` shares; `NewSession`
  owns the child's group; `Join` carries its membership into `Joins`; `Tenant`
  lends to the fresh group and returns `Owns` with the opaque terminal hold.
  Non-tenants return an empty hold. `Spawned<Group>` carries the result.
- **A terminal handoff requires a pinned leader.** `PreparedTerminalLoan::lend`
  accepts only a `LeaderGroup<'_>`, a group signal borrowed from the unreaped
  child that leads it: the unreaped `ChildHandle::leader_group` for a direct tenant, the
  anchor's `Watch::leader_group` for a pipeline. A pgid, membership or session
  leader cannot be converted into one, and the borrow keeps the leader
  unreaped for as long as the loan's handoff uses its number
  ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).
- **The envelope owns its placement.** Linux's `EnvelopedLaunch::spawn` calls
  `Launch::born` with `Step::NewLeader` regardless of request; its trampoline
  hands over the payload's group before it is heard, and its landing is
  Linux-only `Group::Enveloped` on that group's handle. Only a kept envelope is
  spawned so; a surrendered one is spawned detached, and each asserts which it
  is. A requested `Tenant` retains readable stdin and a restoration-only hold,
  without handoff or key attribution. `Confinement::denial_pids` reads the
  pids beneath the envelope, its unreaped child.
- **The anchor is spawned as a bare leader.** `Launch::spawn_leader` returns
  `Spawned<()>` with an empty terminal hold. `AnchorProcess` keeps the child's
  watch, from which it lends and mints its group's handles; the pipeline lends
  only after readiness. There is no runtime check that an ordinary `Group`
  happened to be `Owns`.
- **A launch is spent by its spawn.** Direct and enveloped spawns take their
  launch by value. `Spawned<G>` varies only its group field; terminal
  responsibility stays opaque, and nothing downstream recomputes placement.
- **One birth serves every landing and platform.** `Launch::born` creates
  the child, hears the launcher, a kept envelope's payload group first, and
  lands, in that order. Its landing receives the child's own `LeaderGroup` and
  a clone of the payload's handle, which only a direct launch never has.
- **Failed birth retains the request through teardown.** `born` keeps the
  applied step, child, request and jail until the report and landing finish.
  The child is held in an `Unlanded` until it lands. Dropped unlanded, the
  guard kills the payload's group if one was handed over, then the child's
  fresh group exactly when `Step::leads()`, while its unreaped leader pins the
  ID, then kills/reaps the child; an exit `born` does not write still tears down. Only then does dropping the request
  restore saved state, followed by jail release. The shell settles already-started drains before reporting;
  a pipeline first rolls back and joins. No drain callback retains a reaped
  group ID. An anchor handoff refusal can restore immediately: no stage
  exists and the anchor never changes modes, so input is withheld instead.

**Why.** A group kill must address a group the child actually leads, and a
terminal loan must address a fresh leader in ral's session. Deriving the
landing once prevents platform disagreement; borrowing the leader's pin
prevents an arbitrary numeric pgid from receiving a loan.

See [[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]],
[[internals/an-external-end-to-end|an-external-end-to-end]] and
[[internals/cancellation|cancellation]].
