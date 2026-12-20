---
generated_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
generated_at_date: 2026-12-20
covers_paths: [exarch/src/agent.rs, exarch/src/agent/address_tests.rs, exarch/src/agent/arrival.rs, exarch/src/agent/arrival/, exarch/src/agent/attend.rs, exarch/src/agent/attend/, exarch/src/agent/build.rs, exarch/src/agent/build/, exarch/src/agent/command.rs, exarch/src/agent/command/, exarch/src/agent/deliberate.rs, exarch/src/agent/deliberate/, exarch/src/agent/digest.rs, exarch/src/agent/digest/, exarch/src/agent/engine.rs, exarch/src/agent/engine/, exarch/src/agent/engine_lost.rs, exarch/src/agent/engine_lost/, exarch/src/agent/factory.rs, exarch/src/agent/fleet.rs, exarch/src/agent/fleet/, exarch/src/agent/gauge.rs, exarch/src/agent/gauge/, exarch/src/agent/index.rs, exarch/src/agent/index/, exarch/src/agent/location.rs, exarch/src/agent/location/, exarch/src/agent/nudge.rs, exarch/src/agent/nudge/, exarch/src/agent/nursery.rs, exarch/src/agent/nursery/, exarch/src/agent/outcome.rs, exarch/src/agent/resources.rs, exarch/src/agent/resources/, exarch/src/agent/roster.rs, exarch/src/agent/shell.rs, exarch/src/agent/shell/, exarch/src/agent/testkit.rs, exarch/src/bus/mailbox.rs, exarch/src/bus/mailbox/, exarch/src/bus/transaction.rs, exarch/src/bus/barrier.rs, exarch/src/bus/lease.rs, exarch/src/host.rs, exarch/src/host/, exarch/src/schedule.rs]
---

# Map: exarch / agent

**Every exarch agent attends on its own joined thread; these files hold the owner, its address and mailbox, its children, its engine, the fleet and the host.** The idea is [[design/agents|agents]]; the flow is [[internals/agent-lifecycle|agent-lifecycle]].

## Owner and address

- `agent.rs`: `Agent` owns, in drop order, its mailbox, `Body`, `EngineState`, loss count, fleet reference and `Name` reservation. `Body` holds the log, provider client, nursery, reply, failures, pins, timers, `Gauges` and `Nudges`. `Agent::address` and `Agent::seam` borrow the address and record seam. `SPAWN_FUEL`, `MAX_CONSECUTIVE_LOSSES` (3).
- `agent/shell.rs`: `Agent::ral` borrows the engine from `EngineState` and the body through `Dispatch<'a>` ([[map/exarch/tools|tools]]); it returns an `Evaluated` tool result.

## Mailbox

- `bus/mailbox.rs`: `AgentAddress` wraps one `Arc<Shared>` with the immutable `AgentIdentity` fields and a mutex over the `Cell` (`ControlState`, queue and runtime flags). `root` and `descendant` read the address lineage. `WeakAgentAddress` is held by timers; `AgentMailbox` owns the attending end.
  - `AgentAddress::inspect` lends a read-only `View`; `transact` lends a mutating `Txn`. `AgentMailbox::fence` and `AgentAddress::post_surface` use the engine generation.
  - `Input`, `Command`, `Queued`; `Next` and its borrowed `Hand` (`front`, `take`, `take_steering`, `join`), `Unit`, `Then`.
  - `Admission`, `Gate`, `Refused`, `Ended`, `RebindMode`, `RebindOutcome`; `PARK_POLL` (100 ms).
- `bus/transaction.rs`: `Entered`, the debug-build guard against re-entering a cell during inspection or transaction.
- `bus/barrier.rs`: `Barrier`, `Activity` (an item's lease), `Hold` (`Hold::belongs_to`).
- `bus/lease.rs`: `Lease`, an exchange's scope, cancelled on drop.

## Attending

- `agent/attend.rs`: `Agent::run` maps borrowed `Next` to owned `Work` before effects that need the whole agent; `take_input` commits input take-up. `Agent::exchange`, `Agent::teardown`, `Agent::abort_unready`, schedule firing and resume-at-reset booking.
- `agent/arrival.rs`: `prepare` and `admit` prepare a prompt and its display record; `vet` probes completion claims.
- `agent/deliberate.rs`: `Agent::deliberate` drives provider turns; `admit_assistant` normalises the reply and extracts its calls, and `run_batch` and `answer` drive the ordered batch; `replace_disconnected_engine` replaces an engine found disconnected at a turn boundary. `agent/outcome.rs`: `Outcome`, `Fault`.
- `agent/nudge.rs`: `Nudges`, `Facts`, `BUDGET`, `REPLY_MESSAGE`. `agent/gauge.rs`: `Gauges` holds the optional `Measure` and the context-pressure rungs. `agent/digest.rs`: per-section caps on model-visible results.
- `agent/command.rs`: `take_front` takes a join or calls `take_command`; `AfterTake::{Clear, Close}` carry effects out of the hand.
- `agent/resources.rs`: the agent's `/resources` probe rows (reading `ral_core::protocol::probe::{RetainedCgroupRow, WorkerState}`). `agent/roster.rs`: roster and summary projections. `agent/index.rs`: `BuiltinIndex`, `Grants`, the prompt's builtin index filtered by grants.
- The enquiry handler (`agent/enquiry.rs`, `agent/enquiry/`) and tool dispatch (`agent/tools.rs`) are on [[map/exarch/tools|tools]].

## Children

- `agent/nursery.rs`: `Nursery` (adopted helpers), `Joined`, `Teardown`.
- `agent/build.rs`: `Fleet::start` (with explicit recorded grants), `Agent::born`, `Agent::resume`, `reopen`, `assemble`; `Parent`, `Parent::terms`; `LaunchConfig`, `LaunchEngine`, `WireLaunch`, and `LaunchEngine::guest_session` for the guest's shared engine spec and `FreshSession`. `agent/build/lifecycle.rs`: `Agent::replace_engine`, `Agent::lose`, `Agent::rebind`, `Agent::clear`.
- `agent/spawn.rs` (`Agent::launch`, the `Terminal` guard, `human_child`) is on [[map/exarch/tools|tools]].

## Engines, fleet, host

- `agent/location.rs`: `Location` (`Identity`, `Wire`), where engines are made (`make`, from an `Origin`; `attach`, for a dialled wire engine, the guest's first included); `Unbooted`, why none came up: a refusal, or a wire lost before attach.
- `agent/engine.rs`: `Engine` (`Identity`, `Wire { transport, reaper }`), `Engine::{install, end}`; `deferred_sink` makes a generation-bound `SurfacePoster` that posts worker surface to the address ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]). `agent/engine_lost.rs`: `EngineLost` and replacement notices.
- `agent/factory.rs`: `Factory`, `Dialled`, `Reaper`, the wire location seam; `exarch/src/vm.rs` implements it for a guest ([[map/exarch|exarch]]).
- `agent/fleet.rs`: `Fleet` holds `Launch`, the registry, the human's nursery, the barrier and `bus: Arc<Publisher>`; `take_feed` transfers the feed. `Launch` embeds immutable `policy: LaunchConfig` and the mutable `Recipe` with its system template. `Registry`, `Name`, `Unborn`, `HELPER_IDLE` (five hours).
- `host.rs`: `Host::{start, resume}` are the launch entries ([[map/exarch|exarch]]); `adopt` claims the fleet's feed. `children`, `feed`, `port`, `release`, `revoke`, `try_hold`, `rebind_engine`, `end`.
- `agent/testkit.rs` and `agent/address_tests.rs`: shared agent fixtures and address tests.

## Schedules

- `schedule.rs`: `CronSchedule`, `Trigger`, `Asked`, `parse_duration`, `ScheduleRegistry` (the owner's timers, one per label), `ScheduleInfo`, `RESUME_LABEL`, `WALL_CHECK` (one minute).

## See also

[[map/exarch|exarch]], [[map/exarch/frontend|frontend]], [[map/exarch/tools|tools]], [[map/exarch/builtins|builtins]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].
