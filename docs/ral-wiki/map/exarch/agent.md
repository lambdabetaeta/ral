---
generated_at_commit: a69ebf6f9
generated_at_date: 2026-12-24
covers_paths: [exarch/src/agent.rs, exarch/src/agent/address_tests.rs, exarch/src/agent/arrival.rs, exarch/src/agent/arrival/, exarch/src/agent/attend.rs, exarch/src/agent/attend/, exarch/src/agent/build.rs, exarch/src/agent/build/, exarch/src/agent/command.rs, exarch/src/agent/command/, exarch/src/agent/deliberate.rs, exarch/src/agent/deliberate/, exarch/src/agent/digest.rs, exarch/src/agent/digest/, exarch/src/agent/engine.rs, exarch/src/agent/engine/, exarch/src/agent/engine_lost.rs, exarch/src/agent/engine_lost/, exarch/src/agent/factory.rs, exarch/src/agent/fleet.rs, exarch/src/agent/fleet/, exarch/src/agent/gauge.rs, exarch/src/agent/gauge/, exarch/src/agent/index.rs, exarch/src/agent/index/, exarch/src/agent/location.rs, exarch/src/agent/nudge.rs, exarch/src/agent/nudge/, exarch/src/agent/nursery.rs, exarch/src/agent/nursery/, exarch/src/agent/outcome.rs, exarch/src/agent/recover.rs, exarch/src/agent/resources.rs, exarch/src/agent/resources/, exarch/src/agent/roster.rs, exarch/src/agent/shell.rs, exarch/src/agent/shell/, exarch/src/agent/testkit.rs, exarch/src/bus/mailbox.rs, exarch/src/bus/mailbox/, exarch/src/bus/desk.rs, exarch/src/bus/hold.rs, exarch/src/bus/name.rs, exarch/src/bus/lease.rs, exarch/src/host.rs, exarch/src/host/, exarch/src/schedule.rs]
---

# Map: exarch / agent

**Every exarch agent attends on its own joined thread; these files hold the owner, its address and mailbox, its children, its engine, the fleet and the host.** The idea is [[design/agents|agents]]; the flow is [[internals/agent-lifecycle|agent-lifecycle]].

## Owner and address

- `agent.rs`: `Agent`, `Body`, `EngineState` and `Loss`; `Agent::{address, seam, run_dir}`. `SPAWN_FUEL` and `MAX_CONSECUTIVE_LOSSES` are both 3.
- `agent/shell.rs`: `Agent::ral` borrows the engine from `EngineState` and the body through `Dispatch<'a>` ([[map/exarch/tools|tools]]); it returns an `Evaluated` tool result.

## Desks and mailbox

The lock they live under is `Run`, on [[map/exarch/frontend|frontend]].

- `bus/desk.rs`: `Desk`, the volatile part of one living agent: its identity, whether the feed has it, its lent marks and `Extra`s, and `View`, a borrow of one agent's node, folds and desk.
- `bus/mailbox.rs`: `AgentIdentity` (what an agent is; `Answers`, whom it answers), `AgentAddress` (an identity and the run), `AgentMailbox` (the owner's end, with the agent's name; it alone makes the `Emitter` that writes as the agent, and dropping it takes the desk away, and cuts the root if the agent is still open), `Extra`, `Command`, `Admission`, `Gate`, `Refused` and the `Rebind{Request, Mode, Outcome}` types; `AgentAddress::inspect` lends a `View`.
- `bus/mailbox/next.rs`: `AgentMailbox::{next, drain}` and `Next`, what the owner does next.
- `bus/mailbox/hand.rs`: `Hand`, `Unit` and `Then`, items lent from a desk. `bus/mailbox/queue.rs`: the pending posts as listed and counted, grouped into items by `record/mail.rs`.
- `bus/mailbox/ops.rs`: one agent's operations, each locking once: on `AgentAddress`, `command`, `steer`, `recall`, `stop`, `release`, `revoke`; on `AgentMailbox`, `stop_descendant`, `schedule`, `unschedule`, `fire_schedule`, `narrow_window`.
- `bus/mailbox/decision.rs`: the decisions that cross agents, all on `AgentMailbox`: `birth`, `message`, `deliver_report`, `close`, `dismiss`, `clear`, `rebound`; `DismissError`.
- `bus/name.rs`: `Name`, an agent's hold on its name and `Run::{reserve, hold_name}`.
- `bus/hold.rs`: `Hold`, taken by `Run::try_hold`, and `Hold::rebind`, the only way to rebind a root.
- `bus/lease.rs`: `Lease`, an exchange's scope, cancelled on drop.

## Attending

- `agent/attend.rs`: `Agent::run`, `Work`, `take_input`, `exchange`, `report` and `end_after_work`.
- `agent/arrival.rs`: `prepare`, `admit` and `vet`, for prompts and completion notices.
- `agent/deliberate.rs`: `deliberate`, `round_trip` (provider admission), `run_batch` and `answer`; `agent/outcome.rs`: `Outcome` and `Fault`.
- `agent/nudge.rs`: `Nudges`, `Facts`, `BUDGET`, `REPLY_MESSAGE`. `agent/gauge.rs`: `Gauges` and the conditions its measurements climb (`gauge/judge.rs` decides what to do about the context, `gauge/ration.rs` the ration gauge). `agent/digest.rs`: caps on model-visible results.
- `agent/command.rs`: `take_front` and `Decision`, the attending loop's command projection.
- `agent/resources.rs`: the agent's `/resources` probe rows (reading `ral_core::protocol::probe::{RetainedCgroupRow, WorkerState}`). `agent/roster.rs`: roster and summary projections. `agent/index.rs`: `BuiltinIndex`, `Grants`, the prompt's builtin index filtered by grants.
- The enquiry handler (`agent/enquiry.rs`, `agent/enquiry/`) and tool dispatch (`agent/tools.rs`) are on [[map/exarch/tools|tools]].

## Children

- `agent/nursery.rs`: `Nursery` tracks adopted and retained helpers; `Joined`, a thread that yields its teardown failures; `Nursery::join_all`.
- `agent/build.rs`: `LaunchConfig`, `LaunchEngine`, `WireLaunch`, `Fleet::prepare` and `PreparedAgent::{new, into_owner}`.
- `agent/build/lifecycle.rs`: `Agent::{end, replace_engine, lose, rebind, apply_clear}` and `swap_engine`; `Successor` says whether a fresh engine is there, is still due after a stop, or will not come.
- `agent/recover.rs`: `preflight`, `reopenable`, `PreparedRun::assemble` and `Assembled::{restore_timers, activate, abort}` ([[internals/resume|resume]]).
- `agent/spawn.rs` is on [[map/exarch/tools|tools]].

## Engines, fleet, host

- `agent/location.rs`: `Location` (`Identity`, `Wire`), where engines are made (`make`, from an `Origin`; `attach`, for a dialled wire engine, the guest's first included); `Unbooted`, why none came up: a refusal, or a wire lost before attach.
- `agent/engine.rs`: `Engine` (`Identity`, `Wire { transport, reaper }`), `Engine::{install, read, end}`, the last two stopped by a scope; `deferred_sink` makes a generation-bound `SurfacePoster` that posts worker surface to the address ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]). `agent/engine_lost.rs`: `EngineLost`, its `run_dir` and replacement notices.
- `agent/factory.rs`: `Factory`, `Dialled`, `Reaper`, the wire location seam; `exarch/src/vm.rs` implements it for a guest ([[map/exarch|exarch]]).
- `agent/fleet.rs`: `PreparedFleet`, `Fleet` (the launch, the `Run` and the root nursery), `Launch` (`Launch::{root, helper}` make every identity), `Recipe::fresh`; `HELPER_IDLE` (five hours).
- `host.rs`: `Host::{start, resume}`, which face the signals as soon as the run exists and take the feed by value; `Host::{release, revoke, try_hold, end}` own fleet lifecycle operations ([[map/exarch|exarch]]).
- `agent/testkit.rs` and `agent/address_tests.rs`: shared agent fixtures and address tests.

## Schedules

- `schedule.rs`: `CronSchedule`, `Trigger`, `Asked`, `parse_duration`, `ScheduleRegistry::{fire, restore}`, `ScheduleInfo`, `RESUME_LABEL`, `WALL_CHECK` (one minute).

## See also

[[map/exarch|exarch]], [[map/exarch/frontend|frontend]], [[map/exarch/tools|tools]], [[map/exarch/builtins|builtins]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].
