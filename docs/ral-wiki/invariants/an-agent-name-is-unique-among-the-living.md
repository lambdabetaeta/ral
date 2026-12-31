# An agent name is unique among the living

**An exarchate gives each name to one agent at a time, and a committed birth keeps its name until both certified close and local teardown.**

## Why

- Name-based delivery must resolve to one live agent; a torn or uncertain birth cannot release its name while the writer is failed.
- An ID and a name are reserved in one critical section, so a refused name spends no ID. A name is free when its holder is gone and was either closed at a certified line or never born, the exarchate being healthy. That is asked when the name is wanted, so nothing is reclaimed.
- A retained closed helper can still be read by its parent but holds no name.

## Where

- `NameReservation`, its `Drop` and `Exarchate::{reserve, hold_name}` (`exarch/src/exarchate/name.rs`); `recover::admit` rejects duplicate open names (`exarch/src/record/recover.rs`), so a resumed agent takes its recorded name without asking.
- Tests: `a_certified_close_hides_the_agent_but_reserves_its_name_until_teardown`, `retained_handles_do_not_reserve_a_closed_and_retired_owners_name`, `a_refused_name_spends_no_agent_id` (`exarch/src/agent/fleet/tests/directory.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[a-teardown-cancels-before-it-joins]].
