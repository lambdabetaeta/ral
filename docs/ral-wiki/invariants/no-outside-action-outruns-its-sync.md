# No outside action outruns its sync

**Nothing that acts outside the session's records (a provider request, a shell dispatch, a post's acknowledgement, a frontend's release of a result) happens until the commits it depends on are synced; a failed sync certifies nothing and ends the life.**

## Why

- A commit is provisional once appended: the bus carries it, but only `Signal::Synced` says its prefix survives a crash. An act with outside effects that precedes the sync could not be replayed from the record, so resume would disagree with what the world saw.
- A sync is a watermark over a prefix, so it never waits on later appenders. A reopened writer starts at zero: surviving bytes prove no earlier sync.
- Drawing is exempt. A screen may show a commit before it is synced; it may not act on it.
- A post whose confirmation fails is `Refused::Unsynced`: queued and possibly read, never safe to resend automatically.

## Where

- `Log::sync` notes the last commit under the append lock, runs `sync_data` under a separate sync mutex, rechecks the latch, then publishes the watermark; a failure latches and certifies nothing (`exarch/src/record/log.rs`; `Emitter::sync` in `exarch/src/record/seam.rs`).
- Each provider attempt, including each retry, syncs once in `before_attempt` (`exarch/src/agent/deliberate.rs`, `exarch/src/provider/stream.rs`); any due allowance-meter read waits for the first successful attempt sync (`exarch/src/provider.rs`). Each shell dispatch syncs once in `AgentLog::begin_tool_call` (`exarch/src/record/session.rs`); the result and verdict ride the next sync. Malformed and non-shell calls pay no dispatch sync.
- Other syncs before the act: engine fences before retirement (`agent/build/lifecycle.rs`), schedule changes and context eviction before the enquiry answers (`agent/enquiry/`), model switches (`agent/command.rs`), completion (`agent/spawn.rs`), and externally acknowledged posts, commands, recalls, stops and reports (`exarch/src/bus/mailbox.rs`).
- `AgentMailbox::next` syncs a dirty log when it would park, not before immediate work. Read-only enquiries, pins, reply, the stop enquiry and worker delivery do not sync.
- Frontends hold a result until `Signal::Synced` covers its commit: headless prints a reply only then (`headless.rs`); the TUI persists a model choice only then (`tui/app.rs`, `tui/model_picker.rs`); Synod's job gate releases only then (`desktop/src/assistant/gate.rs`).
- Tests: `an_s1_failure_prevents_the_initial_or_retried_http_request` (`exarch/src/headless/tests/provider_stream.rs`); `a_failed_attempt_sync_does_not_ask_for_a_meter_read` (`exarch/src/provider/rations.rs`); `non_shell_answers_add_no_syncs_to_the_two_scripted_attempts` (`exarch/src/agent/deliberate/tests/scripted.rs`); `a_failed_sync_ends_life_and_never_certifies_its_commit` (`exarch/src/record/seam/tests.rs`); `sync_does_not_hold_the_append_lock_and_certifies_only_its_noted_prefix` (`exarch/src/record/log/tests.rs`); `dispatch_certifies_the_tool_call_and_refuses_on_sync_failure` (`exarch/src/agent/shell/tests.rs`); `narrowed_wire_helper_replacement_syncs_forensic_before_reap_and_preserves_grants` (`exarch/src/agent/build/tests.rs`); `report_syncs_its_status_before_parent_delivery_and_parent_sync` (`exarch/src/bus/mailbox/tests/sync.rs`).

## See also

[[internals/session-record|session-record]], [[invariants/a-failed-append-ends-the-session|a-failed-append-ends-the-session]], [[decisions/260814_one-seam-one-log|one-seam-one-log]], [[internals/agent-lifecycle|agent-lifecycle]].
