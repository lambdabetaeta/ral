# A group id is held until its last kill

A group's id is held until its last kill because no number signals anything.

**No number signals anything: a group signal goes through a capability that
holds the witness of the group's identity, and the witness lives as long as
the capability.** A `Pgid` is a label, for placement (`setpgid`, `tcsetpgrp`),
diagnostics and attribution (`core/src/process/group.rs`). Who may signal a
group is
[[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]];
this page is how a signal reaches that group and no other.

- **There are two capabilities.** A `LeaderGroup<'a>` is a group signal
  borrowed from its leader's unreaped pin. Only `Watch::leader_group` and
  `ChildHandle::leader_group` mint one; on Windows it carries the label
  alone. Its `signal` is the only
  `kill(-pgid)` ral sends to a group it launched. A `GroupHandle` owns its
  witness, and cloning it shares the witness.
- **A leader's witness is its unreaped zombie** (`GroupHandle::led_by`, over an
  `Arc<Watch>`). A pid stays allocated while its zombie is unreaped, and a pgid
  equals its leader's pid, so a number held by an unreaped child names either
  no group or the one that child created. The reaper's `WNOWAIT` leaves the
  zombie to its `Watch`, which reaps only in `reap` and in its drop.
  - A pipeline's group is led by its anchor. `AnchorProcess` and every handle
    `PipelineGroup::owned` mints share the anchor's watch, so the ended anchor
    stays a zombie until the last of them drops, in whatever order the
    collector and the group drop.
  - A lone child that leads its own group is pinned by the handle its collector
    mints from the stage's watch (`CollectState.owned`). Filing its end does not
    reap it: `StageHandle::file_external_end` reaps through `Arc::try_unwrap`,
    which fails while the handle holds a reference. `settle_lone` drops the
    handle after `drained`, once no kill addresses the group.
- **A payload's witness is a pidfd on its original leader** (`PayloadGroup`,
  `GroupHandle::payload`). The payload's leader is not ral's child, so ral
  cannot keep it unreaped, and Linux frees a pid's number at reap even while a
  pidfd holds the process. The payload's group is therefore signalled through
  `pidfd_send_signal` with `PIDFD_SIGNAL_PROCESS_GROUP`, never through `kill`.
  - The trampoline opens the pidfd inside the envelope (`pidfd_open(getpgrp())`),
    as a member of the group whose membership keeps its number from naming
    another group meanwhile, and hands it over before the program starts
    ([[invariants/a-launchs-report-is-the-trampolines-alone|the `group` record]]).
    ral never opens a pidfd from a reported number, which would only move the
    race.
  - The parent admits the descriptor only if the flagged signal 0 through it
    succeeds (`PayloadGroup::received`). Later, `ESRCH` means the group has
    emptied, which is what every caller wanted.
- **Windows' witness is the Job.** A `JobGroup` owns the Job Object, its
  completion port, the leader's process handle and each member's. Every
  `GroupHandle` on the group shares it, and the last one's drop closes the job,
  whose `KILL_ON_JOB_CLOSE` kills any member left. A held process handle keeps
  a member's pid from naming another process, so Ctrl-Break by pid reaches
  members only.
- **A failed birth has no collector to inherit the witness.** `Launch::born`
  holds the child in an `Unlanded` until it lands. The guard's drop kills the
  payload's handle if one was handed over, then the child's fresh group when its
  `Step::leads()`, through the held child's `leader_group` while it is still
  unreaped, and only then kills and reaps the child. A failed joined launch
  leaves the borrowed group to its enclosing owner. `StartFailure::settle` joins
  with an empty kill callback. A pipeline rolls back while its anchor's handle
  still pins the group, even if no stage registered.
- **Any other filed external is reaped as it files**: it has left `stages`, so
  no kill names its pid.

**Why.** A number names a group only while something keeps it from being
reused, and that something is not the number. A kill by a number whose leader
has been reaped can land on a stranger's group. Carrying the witness inside the
capability makes the authority's lifetime and the identity's one lifetime, so
no order of drops can separate them.

See [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]],
[[internals/linux-envelope|linux-envelope]] and
[[internals/pipeline-execution|pipeline-execution]].
