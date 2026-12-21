# An agent name is unique among the living

**A run reserves each live agent's name exclusively, and a committed birth keeps its reservation until both certified close and local teardown.**

## Why

- Name-based delivery must resolve to one live agent; a torn or uncertain birth cannot release its name while the writer is failed.
- A reservation is tied to its intended ID before append, independently of address binding. A retained closed helper can still be read by its parent but holds no reservation.

## Where

- `Name::attempt`, `Drop for Name` and `Registry::{name, reclaim}` (`exarch/src/agent/fleet.rs`); `Log::name_releasable` (`exarch/src/record/log.rs`); `recover::admit_resume` rejects duplicate open names (`exarch/src/record/recover.rs`).
- Tests: `a_certified_close_hides_the_agent_but_reserves_its_name_until_teardown`, `retained_handles_do_not_reserve_a_closed_and_retired_owners_name` (`exarch/src/agent/fleet/tests/directory.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[a-teardown-kills-before-it-joins]].
