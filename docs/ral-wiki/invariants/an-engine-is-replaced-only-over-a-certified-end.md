# An engine is replaced only over a certified end

**No engine is installed in an agent, after a loss, by `/clear` or by a rebind, until the outgoing engine's location certifies that it and every process of its session have stopped; an end that cannot be certified ends the agent instead.**

## Why

Two engines of one agent would run its commands at once: the old engine's workers could still write the agent's files beside a successor, perhaps under other grants. A transport's EOF or an engine's `Ended` speaks for the engine's own threads, not for the processes they forked; only the location that made the engine can say its session is empty. An agent that cannot account for what it ran cannot claim its next grant bounds everything running.

## Where

- `Agent::replace_engine`, `Agent::clear` and `Agent::rebind` install only through `Agent::swap_engine`, which retires the outgoing engine first and calls `Agent::lose` when that end is uncertified (`exarch/src/agent/build/lifecycle.rs`).
- `Engine::end` certifies through `IdentityTransport::end` (no worker survives the grace) or the location's `Reaper` (`exarch/src/agent/engine.rs`). `GuestReaper` asks guest PID 1 over `ports::INIT` (`exarch/src/vm.rs`), which answers `Reaped` only once the engine and its session are buried (`reap_serial`, `ral-guest/src/init/fleet.rs`).
- Pinned by `uncertified_wire_reap_refuses_replacement_and_ends_cleanly` (`exarch/src/agent/build/tests.rs`), `clear_cancels_workers_and_ends_the_agent_when_outgoing_retirement_is_uncertified` (`exarch/src/agent/build/tests/clear.rs`) and `reap_reports_remnants_and_timeouts` (`ral-guest/src/init/fleet.rs`).

## See also

[[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[internals/agent-lifecycle|agent-lifecycle]], [[internals/the-guest|the-guest]], [[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]], [[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]].
