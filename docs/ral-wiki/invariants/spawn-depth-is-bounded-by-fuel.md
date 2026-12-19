# Spawn depth is bounded by fuel

**A fork gives its child one less spawn fuel without debiting the parent, and a zero-fuel spawn is refused, so delegation depth never exceeds the fuel.**

## Why

- Fuel is `SPAWN_FUEL` minus an agent's depth: a function of tree position, the same for every node, so no agent is privileged by a special case.
- The hazard is depth: a model that keeps delegating "redo this" to a fresh child has no reason to stop, and each hop pays a session boot and a thread. Breadth is not debited, since siblings of one turn share the parent's fuel.
- A fleet-wide live-agent cap is rejected: it couples unrelated branches, so one branch's fan-out could starve a sibling's spawn.

## Where

- `SPAWN_FUEL = 3` (`exarch/src/agent.rs`); `Parent::terms` gives an agent child `parent.0.fuel.saturating_sub(1)` and a human child the launch's fuel (`exarch/src/agent/build.rs`).
- `AgentEnquiries::launch` refuses a zero-fuel `` exarch-agents `start `` with `AgentFailure::NoFuel`; the prompt index omits the spawn section for such an agent (`exarch/src/agent/enquiry/agents.rs`, `exarch/src/agent/index.rs`).
- Tests: `fork_fans_out_without_spending_the_parents_fuel` (`exarch/src/agent/build/tests.rs`); `agent_start_refuses_at_zero_fuel_with_the_exhaustion_text`, `fuel_bounds_depth_not_fanout` (`exarch/src/agent/enquiry/tests/agents.rs`).

## See also

[[design/agents|agents]], [[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]].
