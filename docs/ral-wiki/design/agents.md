# Agents

**An agent is one joined thread owning one conversation and one shell; a sub-agent is launched, not called, and returns a value by `reply`; every enduring fact about an agent is a fold of its log.** The mechanism is [[internals/agent-lifecycle|agent-lifecycle]]; the files are [[map/exarch/agent|agent]].

## What an agent is

- The attending thread owns the conversation and the shell's engine; the engine lives at a *location* (in-process or across a wire into a guest or subprocess) that makes and reaps engines behind one seam ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]). Everything else about the agent is a fact in its log or a message to its mailbox ([[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]]).
- An address admits messages and publishes status; holding one holds neither the thread nor the engine. A frontend holds only addresses, through a port ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]).
- A parent is another agent or the human. The human is the fleet's root and has no model, log or engine, so there is no rank to configure: a parent lends its child a fuel, a search setting, an admission rule and whether it returns.
- Lives nest: the fleet contains the human's children, a parent's life contains its helpers', and a life contains its exchanges.

## The log is the agent

- **Every fact that outlives the agent's engine and threads is a fold of its log.** The transcript folds to the context; control commits fold to mail, schedules and model, and the head records the narrowings above the launch ceiling, sealed ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). Working memory (readings, a staged reply) starts empty at every launch.
- **An engine is replaceable; the log endures.** A lost engine ends nothing by itself: a successor booted under the launch's ceiling met with the narrowings the log recorded at birth is installed in its place once its location certifies it stopped. Shell state starts again from the launch recipe; transcript, helpers, pins and schedules stand, and the model is told what the loss cut short ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]). `/clear` does the same on request, on every location. `/new` and `/branch` start a child of the human under the launch ceiling alone, since the human, not the tab that typed the command, is its parent.
- A transition is one commit, even when it changes more than one fold: taking a post and recording its prompt are inseparable, so no fold holds a fact the log lacks ([[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]]).
- Replaying the log from its head rebuilds the live state ([[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]]); a resumed agent is that fold with fresh engines, workers, pins and timers ([[internals/session-record|session-record]]).

## Launched, not called

- **A launch answers at once; the child's value arrives later as a typed message.** A `tool_use` must be answered in the next message, so a call cannot wait on a child that may outlive the turn. The parent keeps working and reads the value by name.
- The child starts from a snapshot of the parent's shell (bindings, working directory, environment) on its own mailbox, scopes and engine. Nothing the child does to its shell flows back; `reply` is the only return path. A live worker handle crosses only withheld ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).
- Memory is the launch's `type`: `amnemon` imports no history, so only the snapshot and the prompt cross; `mnemon` imports the parent's turns and evictions and appends the prompt, sharing the provider's cache. Memory changes neither shell isolation nor authority.
- Selective delegation is data flow: bind a transcript slice, evict the rest under a note, and name the binding in an `amnemon` child's prompt.
- A child's model is `inherit` or a `role` the human bound at launch; a role carries a provider, never a grant.
- Authority is one layer pushed at the spawn ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]]); depth is bounded by fuel ([[invariants/spawn-depth-is-bounded-by-fuel|spawn-depth-is-bounded-by-fuel]]).

## Replying by value

- **A returning agent's value is the argument of its `reply`; prose is never scraped from a step** ([[invariants/a-returning-agent-returns-only-its-reply|a-returning-agent-returns-only-its-reply]]). Helpers and the headless root return; a conversing agent, such as the interactive root, owes nothing and has no `reply`.
- The value is reported after its tool batch; a cancelled batch discards it. The helper then rests, still addressable. The parent reads the value under the type it demands.
- A returning agent owes its parent a report from the parent's post until its status; a life that ends owing reports a failure.
- Debts follow parent edges only, so waits descend a finite tree and a leaf with nothing in flight frees its parent. Peer messages are notes and create no debt, since peer debts could form cycles.

## Harness acts are builtins

- **The shell is the model's only effectful tool** ([[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]]). Spawning, messaging, scheduling, pinning and replying are ral builtins that enquire of the host.
- `exarch-agents` offers `list`, `start`, `message`, `stop`, `dismiss`, `reply` and `read`. `stop` reaches any descendant; `dismiss` ends only one's own helper. The roster shows the agents descended from the reader's founder, the human's child it descends from.
- `exarch-schedules`, `exarch-pins`, `exarch-context` and `exarch-transcript` are the other families ([[design/pins|pins]], [[design/context|context]]).

## Names

- **A name is an agent's only model-facing identity** ([[invariants/an-agent-name-is-unique-among-the-living|an-agent-name-is-unique-among-the-living]]). The model chooses it at `start` and addresses the agent by it thereafter.
- Schedule labels are a separate namespace, so a call aimed at the wrong family fails loudly.

## Stop is not end

- **Stop ends an exchange; end ends a life, and with it its helpers'.**
- Stop (Esc, Ctrl-C, Synod's Stop, SIGINT, `exarch-agents stop`) cancels the current exchange. Helpers, schedules and loose workers survive, and the agent stays steerable ([[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]]).
- End (`/close`, dismissal, the fleet's end, a recording failure, or an engine loss that cannot be replaced: an uncertified end, a successor that fails to boot, or a fourth loss with no run reaching a report between) cancels the life's scope; teardown joins children and jobs before it ends the engine.
- Cancellation travels on scopes, never as a message ([[invariants/a-cancellation-is-not-a-message|a-cancellation-is-not-a-message]], [[internals/cancellation|cancellation]]).
- A job is a recorded busy period, not a scope: it opens when an input is accepted at rest and settles when nothing is queued and nothing is owed.

## Schedules

- **A wakeup schedules the agent, not a worker: a timer posts a prompt to the mailbox, and the agent takes it at a turn boundary.** A spawned worker yields a value the runtime observes; a wakeup yields a prompt the model acts on.
- A trigger is a five-field cron expression in the host's timezone, recurring, or `after <n><s|m|h|d>`, one-shot. Cron because a resident agent's schedules are calendar-anchored and models write cron fluently. The harness also books a one-shot at an instant, to resume a root after a provider reset; the model cannot spell it.
- A label is required and unique among live schedules. A booking keeps its identity across re-arms but not across removal and reuse. A booking's origin, not its label or trigger, says whose it is; the model cannot replace or remove the harness's reset booking. The family exists only under `--allow-schedule`.
- Every occurrence is a wall-clock instant, so a machine suspend delays a fire by at most a minute.
- A conversing agent's schedules survive its jobs and may open a later one. A returning agent's armed schedules hold its job open until it reports; reporting, `/clear` and resuming retire them.

## Rejected

- Tagged prose in the prompt queue as the child's report: tags are forgeable text, and every consumer would parse prose. The report is a typed message rendered to text only for the model.
- A bespoke trigger language (`every`, `daily-at`): a novel surface the model fumbles, weaker than cron at calendar cases.
- A timer that runs ral code: that is `spawn`, a worker producing a value.

## See also

[[internals/agent-lifecycle|agent-lifecycle]], [[map/exarch/agent|agent]], [[design/exarch-architecture|exarch-architecture]], [[design/engine-protocol|engine-protocol]], [[internals/signals-and-gestures|signals-and-gestures]].
