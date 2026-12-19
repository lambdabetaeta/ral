# An agent name is unique among the living

**An agent's name is its only model-facing identity, and no two live agents share one.**

## Why

- The model addresses an agent by the name it chose: `message`, `stop`, `dismiss` and `read` take a name, never an id, so a shared name would misdirect a message or a stop.
- A name is reserved before the child is built and stays reserved through teardown, so a racing second spawn cannot take it.
- Schedule labels are a separate namespace, so a call aimed at the wrong family fails to resolve instead of acting.

## Where

- `Registry::name` reserves a name under the directory lock and answers `Unborn::NameTaken` for a held one; dropping `Name` releases it, after teardown (`exarch/src/agent/fleet.rs`). `check_name` bounds the form (`exarch/src/enquiry.rs`).
- Tests: `racing_reservations_have_exactly_one_owner`, `ended_agents_leave_the_directory_views_but_reserve_their_names_until_drop` (`exarch/src/agent/fleet/tests/directory.rs`); `agent_start_refuses_a_name_already_borne_by_a_live_agent` (`exarch/src/agent/enquiry/tests/agents.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]].
