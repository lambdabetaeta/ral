---
generated_at_commit: 21dcee55
generated_at_date: 2026-12-17
covers_paths: [exarch/src/agent.rs, exarch/src/agent/arrival.rs, exarch/src/agent/arrival/, exarch/src/agent/attend.rs, exarch/src/agent/attend/, exarch/src/agent/build.rs, exarch/src/agent/build/, exarch/src/agent/command.rs, exarch/src/agent/command/, exarch/src/agent/deliberate.rs, exarch/src/agent/deliberate/, exarch/src/agent/digest.rs, exarch/src/agent/digest/, exarch/src/agent/engine.rs, exarch/src/agent/engine/, exarch/src/agent/engine_lost.rs, exarch/src/agent/engine_lost/, exarch/src/agent/factory.rs, exarch/src/agent/fleet.rs, exarch/src/agent/fleet/, exarch/src/agent/gauge.rs, exarch/src/agent/gauge/, exarch/src/agent/handle.rs, exarch/src/agent/handle/, exarch/src/agent/index.rs, exarch/src/agent/index/, exarch/src/agent/loan.rs, exarch/src/agent/loan/, exarch/src/agent/nudge.rs, exarch/src/agent/nudge/, exarch/src/agent/nursery.rs, exarch/src/agent/nursery/, exarch/src/agent/outcome.rs, exarch/src/agent/resources.rs, exarch/src/agent/resources/, exarch/src/agent/roster.rs, exarch/src/agent/shell.rs, exarch/src/agent/shell/, exarch/src/agent/testkit.rs, exarch/src/bus/mailbox.rs, exarch/src/bus/mailbox/, exarch/src/bus/transaction.rs, exarch/src/bus/barrier.rs, exarch/src/bus/lease.rs, exarch/src/host.rs, exarch/src/host/, exarch/src/schedule.rs]
---

# Map: exarch / agent

**Every exarch agent attends on its own joined thread; these files hold the owner, its address and mailbox, its children, its engine, the fleet and the host.** The idea is [[design/agents|agents]]; the flow is [[internals/agent-lifecycle|agent-lifecycle]].

## Owner and address

- `agent.rs`: `Agent` (the owner; fields in drop order), `Body` (log, provider client, nursery, schedule registry, pins, staged reply, `Readings`), `SPAWN_FUEL`.
- `agent/handle.rs`: `AgentHandle` (identity, directories, parent, fuel, search, `AgentAddress`); `founder`, `descendant`; `Ended`.
- `agent/loan.rs`: `Loanable`, `Loan`, the body lent for one foreground shell call.
- `agent/shell.rs`: `Agent::ral` lends the body and runs one call through `shell_eval::run_shell`.

## Mailbox

- `bus/mailbox.rs`: the agent's cell, one mutex over the `Mail`, `Schedules` and `Model` folds and the queued payloads.
  - `AgentMailbox` (the owner's end; its drop ends the home scope), `AgentAddress`, `WeakAgentAddress` (held by timers).
  - `Txn`: `post`, `report`, `schedule`, `unschedule`, `fire`, `change_model`, `narrow`, `clear`.
  - `Input` (`Human`, `Task`, `Message`, `Child`, `Wakeup`, `Surface`), `Command` (`Read`, `Rewrite`, `Model`), `Queued`, `Drained`.
  - `Next` (`Take`, `Command`, `Rung`, `Gone`, `Settled`, `Ended`, `Rebind`), `Admission` (`Free`, `Gated`, `Parent`), `Gate`, `Refused`, `Status`, `Rest`, `RebindMode`, `RebindOutcome`; `PARK_POLL` (100 ms).
- `bus/transaction.rs`: `Entered`, the debug-build guard against re-entering a cell's transaction.
- `bus/barrier.rs`: `Barrier`, `Activity` (an item's lease), `Hold`.
- `bus/lease.rs`: `Lease`, an exchange's scope, cancelled on drop.

## Attending

- `agent/attend.rs`: `Agent::run` (the attend loop), `Agent::exchange`, `Agent::teardown`, schedule firing, the resume-at-reset booking.
- `agent/arrival.rs`: `Agent::admit` turns an `Input` into a prompt; `gone` joins a finished helper.
- `agent/deliberate.rs`: `Agent::deliberate` streams one provider turn; `invoke`, `answer` run its tool batch. `agent/outcome.rs`: `Outcome`, `Fault`.
- `agent/nudge.rs`: `Nudges`, `Facts`, `BUDGET`, `REPLY_MESSAGE`. `agent/gauge.rs`: context-pressure readings and their rungs. `agent/digest.rs`: per-section caps on model-visible results.
- `agent/command.rs`: `Agent::command` runs `Read`, `Rewrite` (`/clear`, `/evict`, `/rewind`, `/close`) and `Model`.
- `agent/resources.rs`: the agent's `/resources` probe rows (reading `ral_core::fact::{WorkerRow, WorkerState}` and `ral_core::process::RemnantRow`). `agent/roster.rs`: roster and summary projections. `agent/index.rs`: `BuiltinIndex`, `Grants`, the prompt's builtin index filtered by grants.
- The desk (`agent/desk.rs`, `agent/desk/`) and tool dispatch (`agent/tools.rs`) are on [[map/exarch/tools|tools]].

## Children

- `agent/nursery.rs`: `Nursery` (adopted helpers), `Joined`, `Teardown`.
- `agent/build.rs`: `Agent::born`, `Agent::resume`, `reopen`, `assemble`; `Parent`, `Parent::terms`; `Agent::clear`, `Agent::rebind`; `LaunchConfig`, `RootEngine`.
- `agent/spawn.rs` (`Agent::launch`, the `Terminal` guard, `human_child`) is on [[map/exarch/tools|tools]].

## Engines, fleet, host

- `agent/engine.rs`: `Engine` (identity or wire), `Rebirth`, `EngineKind`, `Body::retire_engine`. `agent/engine_lost.rs`: `EngineLost`, the words for a severed engine. `agent/factory.rs`: `Factory`, the wire engine seam.
- `agent/fleet.rs`: `Fleet` (launch policy, registry, the human's nursery, the barrier), `Launch`, `Recipe`, `Registry`, `Name`, `Unborn`, `HELPER_IDLE` (five hours).
- `host.rs`: `Host::{found, resume, adopt}`; `children`, `feed`, `port`, `release`, `revoke`, `try_hold`, `rebind_engine`, `end`.
- `agent/testkit.rs`: fixtures shared across agent tests.

## Schedules

- `schedule.rs`: `CronSchedule`, `Trigger`, `Asked`, `parse_duration`, `ScheduleRegistry` (the owner's timers, one per label), `ScheduleInfo`, `WALL_CHECK` (one minute).

## See also

[[map/exarch|exarch]], [[map/exarch/frontend|frontend]], [[map/exarch/tools|tools]], [[map/exarch/builtins|builtins]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]].
