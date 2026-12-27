# A child lands once

**A child's group landing is computed once, at birth, from the placement requested, and nothing downstream recomputes it.** Platform code applies the placement's step to the child and registers platform resources, but builds no group of its own.

## Why

A group kill must address a group the child actually leads, and a terminal loan must address a fresh leader in ral's session. If every reader derived the landing again, platforms and later stages could disagree about which group a child is in; carrying the one result removes the question. What each landing lets a collector signal is [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]].

## Where

- `Placement::land` (`core/src/process/launch/landing.rs`), called inside `Launch::born` (`core/src/process/launch.rs`), derives every direct landing from the request: `Inherit` and `Share` leave it in ral's group, `Share` with a `KeyWatcher` for ral's keys, `NewSession` owns a fresh one, `Join` carries its membership, `Foreground` lends the terminal and owns the group. A Linux wrapper's landing is the group handle of its payload, computed in `WrappedLaunch::spawn` (`core/src/process/launch/wrapper.rs`). The result travels in `Spawned`.
- Pinned by `placement_lands_the_group_its_step_implies` and `spawn_leader_heads_a_group_in_ral_s_session` (`core/src/process/launch/landing.rs`).

## See also

[[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]], [[internals/an-external-end-to-end|an-external-end-to-end]], [[internals/pipeline-execution|pipeline-execution]].
