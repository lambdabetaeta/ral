---
generated_at_commit: 07be3f387b128199af67a1b641710c0d55cc54fa
generated_at_date: 2026-12-19
covers_paths: [exarch/src/agent.rs, exarch/src/agent/arrival.rs, exarch/src/agent/arrival/, exarch/src/agent/attend.rs, exarch/src/agent/attend/, exarch/src/agent/build.rs, exarch/src/agent/build/, exarch/src/agent/command.rs, exarch/src/agent/command/, exarch/src/agent/deliberate.rs, exarch/src/agent/deliberate/, exarch/src/agent/digest.rs, exarch/src/agent/digest/, exarch/src/agent/engine.rs, exarch/src/agent/engine/, exarch/src/agent/engine_lost.rs, exarch/src/agent/engine_lost/, exarch/src/agent/factory.rs, exarch/src/agent/fleet.rs, exarch/src/agent/fleet/, exarch/src/agent/gauge.rs, exarch/src/agent/gauge/, exarch/src/agent/handle.rs, exarch/src/agent/handle/, exarch/src/agent/index.rs, exarch/src/agent/index/, exarch/src/agent/loan.rs, exarch/src/agent/loan/, exarch/src/agent/location.rs, exarch/src/agent/location/, exarch/src/agent/nudge.rs, exarch/src/agent/nudge/, exarch/src/agent/nursery.rs, exarch/src/agent/nursery/, exarch/src/agent/outcome.rs, exarch/src/agent/resources.rs, exarch/src/agent/resources/, exarch/src/agent/roster.rs, exarch/src/agent/shell.rs, exarch/src/agent/shell/, exarch/src/agent/testkit.rs, exarch/src/bus/mailbox.rs, exarch/src/bus/mailbox/, exarch/src/bus/transaction.rs, exarch/src/bus/barrier.rs, exarch/src/bus/lease.rs, exarch/src/host.rs, exarch/src/host/, exarch/src/schedule.rs]
---

# Map: exarch / agent

**Every exarch agent attends on its own joined thread; these files hold the owner, its address and mailbox, its children, its engine, the fleet and the host.** The idea is [[design/agents|agents]]; the flow is [[internals/agent-lifecycle|agent-lifecycle]].

## Owner and address

- `agent.rs`: `Agent` (the owner, fields in drop order; its `EngineState` and `losses`), `EngineState` (`Live`, `Replacing`, `Lost`, `Retired`), `Loss` (`Disconnected`, `Uncertified`), `Body` (log, provider client, nursery, schedule registry, pins, staged reply, `Readings`), `SPAWN_FUEL`, `MAX_CONSECUTIVE_LOSSES` (3).
- `agent/handle.rs`: `AgentHandle` (identity, directories, parent, fuel, search, `AgentAddress`); `root`, `descendant`; `Ended`.
- `agent/loan.rs`: `Loanable`, `Loan`, the body lent for one foreground shell call.
- `agent/shell.rs`: `Agent::ral` lends the body, runs one call through `shell_eval::run_shell`, and replaces an engine its call found disconnected.

## Mailbox

- `bus/mailbox.rs`: the agent's cell, one mutex over the `Mail`, `Schedules` and `Model` folds and the queued payloads.
  - `AgentMailbox` (the owner's end; its drop ends the home scope), `AgentAddress`, `WeakAgentAddress` (held by timers).
  - `Txn`: `commit`, `post`, `report`, `schedule`, `unschedule`, `fire`, `narrow`, `clear`, `generation`, `stoppable`, `interrupt`; `AgentMailbox::fence` and `AgentAddress::post_surface`.
  - `Input` (`Human`, `Task`, `Message`, `Child`, `Wakeup`, `Surface`), `Command` (`Read`, `Rewrite`, `Model`), `Queued`.
  - `Hand` (`front`, `take`, `take_steering`, `join`), `Unit`, `Then`, `Next` (`Take`, `Hand`, `Rung`, `Settled`, `Ended`, `Rebind`), `Admission` (`Free`, `Gated`, `Parent`), `Gate`, `Refused`, `Status`, `Rest`, `RebindMode`, `RebindOutcome` (`Rebound`, `Busy`, `Failed`, `LogRefused`, `Ended`); `PARK_POLL` (100 ms).
- `bus/transaction.rs`: `Entered`, the debug-build guard against re-entering a cell's transaction.
- `bus/barrier.rs`: `Barrier`, `Activity` (an item's lease), `Hold` (`Hold::belongs_to`).
- `bus/lease.rs`: `Lease`, an exchange's scope, cancelled on drop.

## Attending

- `agent/attend.rs`: `Agent::run` (the attend loop), `Agent::exchange`, `Agent::teardown`, `Agent::abort_unready`, schedule firing, the resume-at-reset booking.
- `agent/arrival.rs`: `vet` probes completion claims; `admit` prepares a prompt and its display record.
- `agent/deliberate.rs`: `Agent::deliberate` drives provider turns; `admit_assistant` normalises the reply and extracts its calls, and `run_batch` and `answer` drive the ordered batch; `replace_disconnected_engine` replaces an engine found disconnected at a turn boundary. `agent/outcome.rs`: `Outcome`, `Fault`.
- `agent/nudge.rs`: `Nudges`, `Facts`, `BUDGET`, `REPLY_MESSAGE`. `agent/gauge.rs`: context-pressure readings and their rungs. `agent/digest.rs`: per-section caps on model-visible results.
- `agent/command.rs`: `take_command` prepares and commits `Read`, `Rewrite` and `Model` commands.
- `agent/resources.rs`: the agent's `/resources` probe rows (reading `ral_core::protocol::probe::{RetainedCgroupRow, WorkerState}`). `agent/roster.rs`: roster and summary projections. `agent/index.rs`: `BuiltinIndex`, `Grants`, the prompt's builtin index filtered by grants.
- The enquiry handler (`agent/enquiry.rs`, `agent/enquiry/`) and tool dispatch (`agent/tools.rs`) are on [[map/exarch/tools|tools]].

## Children

- `agent/nursery.rs`: `Nursery` (adopted helpers), `Joined`, `Teardown`.
- `agent/build.rs`: `Fleet::start` (with explicit recorded grants), `Agent::born`, `Agent::resume`, `reopen`, `assemble`; `Parent`, `Parent::terms`; `LaunchConfig`, `LaunchEngine`, `WireLaunch`, and `LaunchEngine::guest_session` for the guest's shared engine spec and `FreshSession`. `agent/build/lifecycle.rs`: `Agent::replace_engine`, `Agent::lose`, `Agent::rebind`, `Agent::clear`.
- `agent/spawn.rs` (`Agent::launch`, the `Terminal` guard, `human_child`) is on [[map/exarch/tools|tools]].

## Engines, fleet, host

- `agent/location.rs`: `Location` (`Identity`, `Wire`), where engines are made (`make`, from an `Origin`; `attach`, for a dialled wire engine, the guest's first included); `Unbooted`, why none came up: a refusal, or a wire lost before attach.
- `agent/engine.rs`: `Engine` (`Identity`, `Wire { transport, reaper }`), `Engine::end`. `agent/engine_lost.rs`: `EngineLost`, the words for a disconnected engine, and the model's replacement notices.
- `agent/factory.rs`: `Factory`, `Dialled`, `Reaper`, the wire location seam; `exarch/src/vm.rs` implements it for a guest ([[map/exarch|exarch]]).
- `agent/fleet.rs`: `Fleet` (launch policy, registry, the human's nursery, the barrier), `Launch`, `Recipe`, `Registry`, `Name`, `Unborn`, `HELPER_IDLE` (five hours).
- `host.rs`: `Host::{start, resume, adopt}`; `children`, `feed`, `port`, `release`, `revoke`, `try_hold`, `rebind_engine`, `end`.
- `agent/testkit.rs`: fixtures shared across agent tests.

## Schedules

- `schedule.rs`: `CronSchedule`, `Trigger`, `Asked`, `parse_duration`, `ScheduleRegistry` (the owner's timers, one per label), `ScheduleInfo`, `RESUME_LABEL`, `WALL_CHECK` (one minute).

## See also

[[map/exarch|exarch]], [[map/exarch/frontend|frontend]], [[map/exarch/tools|tools]], [[map/exarch/builtins|builtins]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].
