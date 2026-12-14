# A group id is held until its last kill

**No number signals a group: every group signal goes through a capability that holds the witness of the group's identity for as long as the capability lives.**

A `Pgid` is a label, used for placement (`setpgid`, `tcsetpgrp`), diagnostics and attribution. The witness is one of three, one per kind of group:

- **an unreaped leader**: a pgid equals its leader's pid, and a pid stays allocated while its zombie is unreaped, so the number names either no group or the one that child created;
- **a pidfd on the payload's original leader**, for an envelope's payload group, whose leader is not ral's child and so cannot be kept unreaped;
- **the Job Object**, on Windows, whose open handles keep every member's pid from naming another process.

## Why

A number names a group only while something keeps it from being reused, and that something is not the number. A `kill` by a number whose leader has been reaped can land on a stranger's group. Carrying the witness inside the capability makes the authority's lifetime and the identity's one lifetime, so no order of drops can separate them. Who may use a capability is [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]; how each witness is kept is told in [[internals/linux-envelope|linux-envelope]] and [[internals/pipeline-collector|pipeline-collector]].

## Where

- `LeaderGroup::signal` is the only production `kill(-pgid)` (`core/src/process/group.rs`). A `LeaderGroup` borrows its leader's unreaped pin and is minted only by `Watch::leader_group` and `ChildHandle::leader_group`.
- `GroupHandle` owns its witness (`Identity::{Leader, Payload, Job}`); a payload group is signalled only by `pidfd_send_signal` with `PIDFD_SIGNAL_PROCESS_GROUP` (`core/src/process/group/pidfd.rs`).
- Pinned by `a_payload_group_is_killed_through_its_pidfd_after_its_leader_is_reaped` and `an_emptied_payload_group_answers_esrch_and_is_signalled_silently` in `core/src/process/launch/identity_tests.rs`.

## See also

[[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]], [[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]].
