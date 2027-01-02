---
generated_at_commit: 15bf21b56
generated_at_date: 2026-12-30
covers_paths: [exarch/src/agent.rs, exarch/src/agent/address_tests.rs, exarch/src/agent/arrival.rs, exarch/src/agent/arrival/, exarch/src/agent/main_loop.rs, exarch/src/agent/main_loop/, exarch/src/agent/build.rs, exarch/src/agent/build/, exarch/src/agent/command.rs, exarch/src/agent/command/, exarch/src/agent/living_grant.rs, exarch/src/agent/living_grant/, exarch/src/agent/listen.rs, exarch/src/agent/listen/, exarch/src/agent/exchange.rs, exarch/src/agent/exchange/, exarch/src/agent/digest.rs, exarch/src/agent/digest/, exarch/src/agent/engine.rs, exarch/src/agent/engine/, exarch/src/agent/engine_lost.rs, exarch/src/agent/engine_lost/, exarch/src/agent/factory.rs, exarch/src/agent/fleet.rs, exarch/src/agent/fleet/, exarch/src/agent/gauge.rs, exarch/src/agent/gauge/, exarch/src/agent/folder_host.rs, exarch/src/agent/index.rs, exarch/src/agent/index/, exarch/src/agent/nudge.rs, exarch/src/agent/nudge/, exarch/src/agent/outcome.rs, exarch/src/agent/recover.rs, exarch/src/agent/resources.rs, exarch/src/agent/resources/, exarch/src/agent/roster.rs, exarch/src/agent/shell.rs, exarch/src/agent/shell/, exarch/src/agent/testkit.rs, exarch/src/exarchate/mailbox.rs, exarch/src/exarchate/mailbox/, exarch/src/exarchate/live_agent.rs, exarch/src/exarchate/name.rs, exarch/src/exarchate/lease.rs, exarch/src/host.rs, exarch/src/host/, exarch/src/schedule.rs]
---

# Map: exarch / agent

**Every exarch agent attends on its own joined thread; these files hold the owner, its address and mailbox, its children, its engine, the fleet and the host.** The idea is [[design/agents|agents]]; the flow is [[internals/agent-lifecycle|agent-lifecycle]].

## Owner and address

- `agent.rs`: `Agent`, `Body`, `EngineState` and `Loss`; `Agent::{address, emitter, dir}`. `SPAWN_FUEL` and `MAX_CONSECUTIVE_LOSSES` are both 3.
- `agent/shell.rs`: `Agent::ral` borrows the engine from `EngineState` and the body through `Dispatch<'a>` ([[map/exarch/tools|tools]]); it returns an `Evaluated` tool result.

## Live agent state and mailbox

The lock they live under is `Exarchate`, on [[map/exarch/frontend|frontend]].

- `exarchate/live_agent.rs`: `LiveAgent`, the in-memory state of one living agent: its identity, whether its birth is told, its `offered_posts` and `PostDetail`s, `InHand` (what its owner has in hand), and `View`, a borrow of one agent's node, folds and live state.
- `exarchate/mailbox.rs`: `AgentIdentity` (an agent’s fixed identity, including `ReportsTo`), `AgentAddress` (an identity and the exarchate), `Actor` (who acts as an agent on others: its owner, or a worker of its shell), `AgentMailbox` (the owner's end; it alone makes the `Emitter` that writes as the agent, and dropping it removes the live state, and cuts the root if the agent is still open), `PostDetail`; `AgentAddress::inspect` lends a `View`.
- `exarchate/mailbox/next.rs`: `AgentMailbox::{wait, drain}` and `Next`, what the owner does next, `State::is_busy` (whether an agent has something to do) and `quiesced_with`.
- `exarchate/mailbox/offered.rs`: `OfferedItems` holds the offered `OfferedItem`s; `FollowUp` specifies what to open after taking them. `exarchate/mailbox/queue.rs`: the pending posts as taken and counted, grouped into items by `record/mail.rs`.
- `exarchate/mailbox/ops.rs`: one agent's operations, each locking once: on `AgentAddress`, `stop_current`, `hear`; on `Actor`, `post_ending`, `lost_shell`, `stop_descendant`; on `AgentMailbox`, `shell_ended`, `take_heard`, `briefed`, `schedule`, `unschedule`, `narrow_window`; on the exarchate's guard, `fire_due`.
- `exarchate/mailbox/decision.rs`: the decisions that cross agents: on `Actor`, `birth`, `dismiss`; on `AgentMailbox`, `reply`, `close`, `clear`, `rebound`; `DismissError`. `exarchate/mailbox/board.rs`: `Actor::{post, publish}`, the one way to the board.
- `exarchate/name.rs`: `NameReservation`, a name held while a birth is prepared, and `Exarchate::reserve` ([[invariants/a-name-is-never-freed|a-name-is-never-freed]]).
- `exarchate/lease.rs`: `Lease`, an exchange's scope, cancelled on drop.

## Attending

- `agent/main_loop.rs`: `Agent::run`, `Work`, `take_input`, `exchange`, `answered` and `end_after_work`.
- `agent/arrival.rs`: `prepare`, `admit` and `vet`, for prompts and completion notices.
- `agent/exchange.rs`: `deliberate`, `round_trip` (provider admission), `run_batch` and `answer`; `agent/outcome.rs`: `Outcome` and `Fault`.
- `agent/nudge.rs`: `Nudges`, `Facts`, `BUDGET`, `REPLY_MESSAGE`. `agent/gauge.rs`: `Gauges` and the conditions its measurements climb (`gauge/judge.rs` decides what to do about the context, `gauge/ration.rs` the allowance gauge and `ModelReminders`). `agent/digest.rs`: caps on model-visible results.
- `agent/command.rs`: `take_front` and `Decision`, the attending loop's command projection.
- `agent/living_grant.rs`: `Fleet::renew` puts a new grant into the `Recipe`; `Agent::take_grant` lays it, before each request and command, and `Agent::new_grant` tells of it.
- `agent/folder_host.rs`: `FolderHost`, the folders as the agent layer knows them, `Rebind`, `RebindOutcome` and `Agent::change_folders`.
- `agent/resources.rs`: the agent's `/resources` probe rows (reading `ral_core::protocol::probe::{RetainedCgroupRow, WorkerState}`). `agent/roster.rs`: roster and summary projections. `agent/index.rs`: `BuiltinIndex`, the prompt's builtin index and sections, which name nothing that `refusal` (`agent/enquiry/allowed.rs`) refuses the agent.
- The enquiry handler (`agent/enquiry.rs`, `agent/enquiry/`) and tool dispatch (`agent/tools.rs`) are on [[map/exarch/tools|tools]].

## Children

- `agent/build.rs`: `LaunchConfig`, `LaunchEngine::{home, remote}` (a factory, and the session each engine begins with), `Fleet::prepare` and `PreparedAgent::{new, into_owner}`.
- `agent/build/lifecycle.rs`: `Agent::{end, replace_engine, lose, end_shell, make_shell, rebind, apply_clear}` and `swap_engine`; `Successor` says whether a fresh engine is there, is still due after a stop, or will not come.
- `agent/listen.rs`: `listen`, the thread that brings a listener what its MCP server says, as mail ([[design/mcp|mcp]]).
- `agent/recover.rs`: `preflight`, `reopenable`, `PreparedExarchate::assemble` and `Assembled::{activate, abort}` ([[internals/resume|resume]]).
- `agent/spawn.rs` is on [[map/exarch/tools|tools]].

## Engines, fleet, host

- `agent/engine.rs`: `Engine` (`Identity`, `Socket { transport, reaper }`), `Engine::{install, read, end}`, the last two stopped by a scope, and `sever`; `session_host` makes the `ShellHost` of one generation, which records what the shell's workers surface, posts their endings and answers what they ask. `agent/engine_lost.rs`: `EngineLost`, its `dir` and replacement notices.
- `agent/factory.rs`: `Factory`, which makes an exarchate's engines from an `Origin` and says for which `ShellLocation` a resume needs it; `LocalFactory`, the one in this process; `Dialled::attach`, `undialled` and `Reaper`, for a socket factory. `exarch/src/vm.rs` has a guest's and `exarch/src/place/link.rs` a place's ([[map/exarch|exarch]]).
- `agent/fleet.rs`: `PreparedFleet`, `Fleet` (the launch and the `Exarchate`), `Launch` (`Launch::{root, helper}` make every identity, `threads` holds every agent's until `Fleet::join`), `ChildThread`, a thread that yields its teardown failures, `Recipe::fresh`; `AGENT_IDLE` (five hours).
- `host.rs`: `Host::{start, resume}`, which face the signals as soon as the exarchate exists; `Host::end` ends the fleet ([[map/exarch|exarch]]).
- `agent/testkit.rs` and `agent/address_tests.rs`: shared agent fixtures and address tests.

## Schedules

- `schedule.rs`: `Cron` (written as its text), `Trigger`, `parse_duration`, `IdleLimit`, `ScheduleInfo`, `RESUME_LABEL`, `WALL_CHECK` (one minute). Bookings are `record/schedules.rs`; `State::first_booked` (`exarchate/mailbox/next.rs`) finds the one that falls due first.

## See also

[[map/exarch|exarch]], [[map/exarch/frontend|frontend]], [[map/exarch/tools|tools]], [[map/exarch/builtins|builtins]].
