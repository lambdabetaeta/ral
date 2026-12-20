# Replaying the log rebuilds the live state

**Folding an agent's log from its head yields exactly the context, mail, schedules and model that were live at that commit.**

## Why

- The log is the only durable source, so a resumed session is whatever the fold says; any live state the fold cannot reproduce is lost at resume or, worse, differs from it silently.
- Live and replay take the same step: `Context::step` for the context and `ControlState::step` for mail, schedules and model. Replay discards its state on refusal; refusal of a live control record is an invariant failure.
- `commit_to` appends before stepping, so a failed append changes no fold.
- Reopening reconstructs the recorded state before withdrawing pending posts, settling an open job and retiring schedules. Engines and timers are not replayed.

## Where

- `ControlState::{open, step}` (`exarch/src/record/control.rs`); `Emitter::commit_to` (`exarch/src/record/seam.rs`); `context::resume` (`exarch/src/record/context/resume.rs`).
- Tests: `random_cell_operations_keep_queue_equal_to_mail_and_file_replay_equal_to_cell` (`exarch/src/bus/mailbox/tests/acceptance.rs`); `resume_matches_live_after_a_small_edit_sequence_family` (`exarch/src/record/session/tests.rs`).

## See also

[[internals/session-record|session-record]], [[internals/context-fold|context-fold]], [[internals/agent-lifecycle|agent-lifecycle]], [[design/agents|agents]], [[invariants/the-record-only-grows|the-record-only-grows]].
