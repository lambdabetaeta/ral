# A name is never freed

**A name is one agent's for the life of the session: no birth takes a name that an agent was born with, ended or not.**

## Why

- Whoever remembers a name, a model or a person, never reaches another agent by it.
- The log's states keep the name of each agent born, the ended too, so a birth asks them: there is no index to keep, and a resume has nothing to rebuild. No fold relies on it, so `Line::apply` has no rule for it. Where a log has two bearers of a name, it means the newest.
- A name is held apart only while its birth is prepared. The ID and the name are reserved in one critical section, so a refused name spends no ID, and a birth that fails before its line frees both.
- The refusal says how the bearer stands, and offers the asker only what the asker can do: tag it, `/focus` it, or choose another name.

## Where

- `Exarchate::reserve` and `NameReservation` (`exarch/src/exarchate/name.rs`), `Log::bearer` (`exarch/src/record/log.rs`).
- Tests: `a_name_is_never_freed`, `a_refused_name_spends_no_agent_id`, `racing_reservations_have_exactly_one_owner` (`exarch/src/agent/fleet/tests/directory.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]].
