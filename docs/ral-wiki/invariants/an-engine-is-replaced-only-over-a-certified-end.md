# An engine is replaced only over a certified end

**No engine of an agent boots after a loss, or is installed by `/clear` or a rebind, until the outgoing engine's location certifies that it and every process of its session have stopped; an end that cannot be certified ends the agent instead.**

## Why

Two engines of one agent would run its commands at once: the old engine's workers could still write the agent's files beside a successor, perhaps under other grants. A transport's EOF or an engine's `Ended` speaks for the engine's own threads, not for the processes they forked; only the location that made the engine can say its session is empty. An agent that cannot account for what it ran cannot claim its next grant bounds everything running.

## Where

- `Agent::replace_engine` (through `successor`), `Agent::clear` and `Agent::rebind` end the outgoing engine before installing the next, and `Agent::lose` ends the agent when that end is uncertified (`exarch/src/agent/build/lifecycle.rs`).
- `Engine::end` certifies through `IdentityTransport::end` (no worker survives the grace) or the location's `Reaper`; `UninstalledEngine` reaps an engine acquired and never installed (`exarch/src/agent/engine.rs`). `GuestReaper` asks guest PID 1 over `ports::INIT` (`exarch/src/vm.rs`), which answers `Reaped` only once the engine and its session are buried (`reap_serial`, `ral-guest/src/init/fleet.rs`).
- Pinned by `uncertified_wire_reap_refuses_replacement_without_dialling_and_ends_cleanly` and `post_dial_birth_failures_discharge_uninstalled_engine_reaper` (`exarch/src/agent/build/tests.rs`), `clear_records_both_teardown_failures_and_breaks_command_loop_when_both_outgoing_and_fresh_fail` (`exarch/src/agent/build/tests/clear.rs`) and `reap_reports_remnants_and_timeouts` (`ral-guest/src/init/fleet.rs`).

## See also

[[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[internals/agent-lifecycle|agent-lifecycle]], [[internals/the-guest|the-guest]], [[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]], [[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]].
