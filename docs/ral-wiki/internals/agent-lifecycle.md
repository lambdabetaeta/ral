---
verified_at_commit: f19f98f9caa5952712477dcb149b6e1ac393e2c4
verified_at_date: 2026-12-19
anchors: [AgentMailbox, Txn, Mail, Agent::run, run_batch, AgentLog::begin_tool_call, Agent::teardown, Agent::replace_engine, EngineState, Parent::terms, Nursery, Loanable, Host::try_hold]
---

# An agent's life

**An agent's joined thread lends items from its mailbox, commits their take-up, runs exchanges, pays reports and joins its children.** The idea is in [[design/agents|agents]]; the files are in [[map/exarch/agent|agent]].

## The owner and its cell

- `Agent` is owned by the one thread that attends it. Its fields drop in the order that ends life: the mailbox (which cancels the agent's home scope), then the body's nursery (which joins helpers), then the engine state, then the reserved name.
- The body holds the conversation (`AgentLog`, whose `Context` is a fold of the transcript and whose `grants()` are the narrowings recorded at birth), the provider client, the nursery, the schedule registry, pins, the staged reply and teardown failures. Beside it sit `EngineState` (`Live { engine }`, `Replacing` between two engines, `Lost` with a `Loss` of `Disconnected` or `Uncertified`, or `Retired`) and `losses`, the replacements since a run last reached a report. An agent owns the console iff it has no parent. The fleet's `Launch` holds the `Location` that makes and reaps every engine ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- The cell, under one mutex in `AgentMailbox`, holds the three control folds (`Mail`, `Schedules`, `Model`), the engine generation and the queue. `AgentAddress` is the cloneable face of the cell; timers hold a `WeakAgentAddress`.
- A frontend, a parent or a timer reaches an agent only through its address. Retaining one retains neither the owner nor the engine.

## Control commits

A control commit is one line of the agent's log that steps the cell's folds. Only the record and bus modules construct one ([[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]]).

1. `AgentAddress::transact` locks the cell, runs a closure on a `Txn`, unlocks, then notifies. The closure never holds a guard out, and no transaction spans a provider request, a dispatch, a join or a `Context` access.
2. Posting appends `Posted` and queues its payload. Commits that consume posts prune their slots. A lent payload leaves its slot in place, so while the mailbox owner exists the queue's post ids equal `Mail::pending` in order. Dropping the owner discards the payloads without withdrawing the durable posts.
3. The journal appends the line and steps the three folds in one call; a failed append steps nothing ([[internals/session-record|session-record]]).
4. A post or command from outside syncs the journal after the cell unlocks and before it is acknowledged. A failed sync answers `Refused::Unsynced`: queued, possibly already read, not certified.
5. A poisoned cell is a dead agent: the journal latches, the home scope is cancelled, posts answer `Refused::Ended`, and a helper tells its parent `Failed` itself, at most once (`Shared::failure_noticed`).
6. Only `Txn::report` takes a second cell lock: its fixed parent's, after its own. Debug builds panic on same-thread re-entry.

## Attending

`Agent::run` loops until the cell ends:

1. Publish `WaitingOnAgents` if a helper owes a report, else `Ready`. `AgentMailbox::next` checks for an ended home, a pending rebind, a rung timer, then an admissible queued item, in that order.
2. Lending any item takes an `Activity` lease from the fleet's barrier. Only a lent input installs an exchange. The hand borrows the mailbox; dropping it restores surviving payloads, including on unwind.
3. An admitted input commits `Taken`, its prompt and any display records together, with `JobOpened` if no job is open. A declined input commits only `Taken`; an input recalled while lent is not taken. Commands commit their prepared records with `Taken`; a `Join` needs no commit.
4. With no item ready, a job open, no helper owing and no armed returning-agent schedule, `next` commits `JobSettled` under the lock that found the queue empty. When about to park with a dirty log it unlocks, syncs and rechecks; a clean park needs no sync.

An exchange is one input through its continuations. After each deliberation the owner reads the debt before the queue and nudges within the repair budget; a nudge continues the exchange and never enters the queue. At a tool boundary the owner fires due schedules and borrows the drainable prefix. It takes consecutive inputs with their steering records on one line, then commands in queue order; the first rewrite command bounds the drain. `Transient::ExchangeEnded` follows every exchange.

Admission decides which inputs may open a job at rest. Commands, `Child` and `Join` bypass the admission gate.

| `Admission` | at rest it admits |
|---|---|
| `Free` | any input |
| `Gated` | any input, once per release; the release is consumed by opening a job |
| `Parent { idle }` | human and parent input; a peer message to a resting helper is refused |

A resting `Parent` agent ends itself, cancelling its home with `TimedOut`, after `idle` with nothing admissible (`HELPER_IDLE`, overridden by `--helper-idle`). Reading, focus and probes do not renew it.

## Dispatch and loans

- `run_batch` records each call's answer before starting the next. A writer failure stops the deliberation; it is not a tool response.
- A valid `ral` call commits and syncs its dispatch before entering the shell, then commits its result and verdict together without a sync. Malformed and non-shell calls record their display or forensic record with their result, without dispatch or sync ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]).
- Enquiry reads record nothing. Local acts commit their effect and row together when there is a durable effect, then apply live state; schedule and context edits sync before answering. The stop enquiry holds the descendant's cell, records the caller's row without taking its cell, then interrupts the target.
- A foreground shell call borrows the body: `Loanable::lend` moves it into a `Loan` for one dispatch and returns it on success and on unwind. The call's `AgentEnquiries` reaches the body through that loan; after return a later enquiry is refused. A worker cannot enquire.
- After a panic or on reopen, the dispatch locus locates the surviving observations, writes and enquiry testimony. Those records word the answer without claiming the shell entered or finished. Untouched calls are answered as unrun; completed calls are neither answered again nor replayed ([[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]]).

## Jobs and Stop

A job is the recorded busy period from `JobOpened` to `JobSettled`; it is not a cancellation scope.

- Input arriving mid-job opens no second job. A stale or absent job id does nothing.
- `AgentAddress::stop(job)` (TUI and Synod, through `Port::stop`) marks that job stopped, cancels the latest exchange with `Interrupted` and recalls queued human text, all under the cell lock. The `` `stop `` enquiry and SIGINT stop the open job and leave the queue; the enquiry records its row before it interrupts.
- Stop leaves helpers, schedules and loose shell workers alone; further input may run inside the same stopped job, and a helper's report can wake the agent within it.
- Ending a life is separate: `AgentHandle::end`, `/close`, `Host::end`, a writer failure or an unrecoverable engine loss (`Agent::lose`) cancels the home scope with `Cancelled`. Transport disconnection itself binds no host `ScopeNode`, so a drop during a provider stream, helper wait or idle period cancels nothing. Homes nest, so a parent's end ends its helpers'.
- A job that settles while the agent owes its parent reports `Stopped` if it was stopped, otherwise the last outcome's reason, which is `NoReply` for a finish without `reply`.

## Engine replacement

**A disconnected engine is replaced where its owner next touches it; transcript, helpers, pins and schedules stand.** The law is [[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]].

- Where a loss is met, and how the model hears it:
  - `Agent::ral` dispatches through `dispatch_to_report`. `DispatchLoss::NotSent`, a transport disconnected before the frame left, answers that the command did not run; `DispatchLoss::InFlight` keeps the call's audit and answers that its effects are unknown; a run that reached `Report::Ran` and whose `workers()` probe then disconnects keeps its rendered result and appends the notice.
  - `replace_disconnected_engine` runs at deliberation entry, after the prompt's take-up, and after a batch, once tool results, due schedules, the mailbox drain and the gauges' probes (`climbed`) are in. Its notice is a `Voice::Harness` steering line.
  - An arrival's worker probe, `/resources` and the end-of-exchange nudge probe never replace: a failed probe leaves the transport disconnected, and the next boundary replaces it.
- `Agent::replace_engine`, through `successor`:
  1. If `losses` already stands at `MAX_CONSECUTIVE_LOSSES` (3), end instead.
  2. Tell the location (`EngineLost::replacing`; a guest's factory captures its console at the first loss only), then fence the old generation and sync `EngineReplacing` ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]). A failed record ends instead.
  3. Boot the successor at the location under `log.grants()`, the launch's current recipe and the agent's console. A failed boot records a `Forensic::Error` and ends instead.
  4. Swap it in through `swap_engine`, then count the loss.
- Ending instead is `Agent::lose(Loss::Disconnected)`: it retires any engine still live, records `EngineDisconnected`, tells the location, leaves the state `Lost` and ends the home scope. The model's call hears that the engine stopped.
- `Agent::swap_engine`, shared by replacement, rebind and `/clear`, retires the outgoing engine, the state `Replacing` meanwhile. An uncertified end is `Agent::lose` with the caller's loss (the disconnection on replacement, `Loss::Uncertified` on rebind and `/clear`), the fresh engine dropped unused; else it installs the fresh engine at the generation returned by the fence and resets the gauges' engine-local latches.
- Any dispatch that reaches a `Report` resets `losses`.
- `run_batch` checks for a live engine, then the batch's original generation, then cancellation before each call. Loss answers the remainder with the engine's diagnosis; replacement answers `UNRUN_AFTER_REPLACEMENT`. Cancellation leaves the debt for `halted` to answer and record with the cancellation.

## The hold, rebind and `/clear`

- `Host::try_hold` takes the `Barrier` only while no lease is out and never waits. While the `Hold` lives no agent takes up an item, so no exchange or command runs and no engine is dialled; an open job may still settle. A parked owner sees the release at its next `PARK_POLL`.
- Synod gates each job across its folders' baseline and closing walks: a `Gated` root opens a job per release, and `Host::revoke` withdraws an unused one, answering `Busy` while an input that may open a job is in hand or a job is open ([[decisions/261125_hot-shared-folders|hot-shared-folders]], [[internals/a-folder-change|a-folder-change]]).
- `Host::rebind_engine` takes `&mut Hold`, asserts that it is its own fleet's (`Hold::belongs_to`), and refuses a helper and a fleet with more than one root; the request waits in the root's cell and `next` answers `Rebind` before any item ([[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]]).
- `Agent::rebind` answers `Busy` under `SpareBusy` while workers or helpers run, and refuses a wire location with `Failed`. A teardown failure already recorded ends the root unrebound (`RebindOutcome::Ended`). Otherwise it boots the fresh engine in process from the recipe with the new grants and cwd, renders its prompt, commits and syncs it on the fence line, dismisses helpers, then swaps engines and stores the new recipe. A helper that went uncertified ends the root with `Ended` before the swap, and an uncertified outgoing engine within it. Before the swap, a prompt the fresh engine cannot render is `Failed` and one the log refuses is `LogRefused`, the fresh engine dropped unused.
- `/clear` runs on any location: preflight the context, boot the fresh engine at the location under `log.grants()`, commit and sync `Cleared` on the fence line, dismiss helpers, swap engines, then clear pins and schedules, reset working memory and withdraw queued reports and wakeups; human text, messages and commands stay queued. An uncertified end of the outgoing engine ends the agent; a helper's is kept as a failure.
- **An engine fence linearises against worker delivery.** It withdraws pending surfaces on its line and advances the generation before unlocking. A delivery before the fence can be withdrawn; a delivery after it from the old engine commits nothing.

## Births

Every agent is born through `Agent::born` (a fresh log) or reopened from one; `Parent::terms` is the only case split between a human's child and a helper.

| terms | human's child | helper |
|---|---|---|
| fuel | the launch's | the parent's, less one |
| search | the launch's | the parent's |
| admission | the launch's | `Parent { idle }` |
| returns | the launch's | true |
| home scope | under the fleet root | under the parent's home |

1. The name is reserved before anything is built ([[invariants/an-agent-name-is-unique-among-the-living|an-agent-name-is-unique-among-the-living]]).
2. An engine is installed only by `Agent::assemble` or `Agent::swap_engine`; every failure before then (attach, probes, prompt, log) drops it, which certifies nothing, since it ran no command. `Fleet::start` boots the first root's engine from the launch recipe, or attaches the engine its guest started on the control wire. A helper's `` exarch-agents `start `` refuses at zero fuel and asks the location for a child of the marshalled parent (`Location::make` with `Origin::Child`: in process, or a factory engine attached with that origin). `Agent::born` probes the engine's `recorded_grants` and records it as `Started.grants` ([[design/engine-protocol|engine-protocol]]).
3. `Agent::launch` starts the thread, announces `Born`, queues the first input (a helper's `Input::Task`) and hands the agent over. A failed thread start tears the agent down on the caller.
4. The parent's `Nursery` adopts the helper's join handle. The human's children are adopted by the fleet's own nursery, which `Host::end` drains repeatedly so births racing the end are joined too.
5. `/new` and `/branch` boot a child of the human at the launch's location, with the console and no recorded narrowings; `/branch` imports the transcript, not shell state. `Agent::resume`, for in-process launches only, reopens each root not closed with its engine booted under the grants its `Started` head records, folds the log, and commits one line that withdraws pending posts, settles an open job and retires schedules. Shell state, workers, pins and timers start empty; debt for input taken but unanswered survives.

## The report owed to a parent

Debt is `Mail::owes`: the agent returns, and either took up a parent's post since its last `Status` or has one pending. A helper owes from its task's post; a returning child of the human owes from a human post; a conversing agent owes nothing. Human input to a helper, peer messages and wakeups create none.

1. A job that settles owing, a `reply`, a failure or a teardown calls `Txn::report`, which commits `Status`, retires schedules and withdraws queued wakeups, then posts `Child` to the parent iff the agent owed, still holding its own cell.
2. After life ends the report withdraws every pending post, so an ended, reported helper owes nothing even before its thread is joined.
3. The parent's `Rest::pending` is `Nursery::owing`: an unjoined helper that owes. The parent does not settle while it is true, so it cannot rest between seeing the debt and hearing the report.
4. `Join`, the helper thread's last queue item, makes the parent join that helper without a model prompt. `Input::Child` reaches the model only for an adopted, unjoined helper.
5. A returning agent that finishes owing without a reply is nudged; past the budget its report is `Failed` ([[invariants/a-returning-agent-returns-only-its-reply|a-returning-agent-returns-only-its-reply]]).

## Teardown

`Agent::teardown` leaves the state `Retired`, so a repeat or `Drop` does nothing.

1. Clear the schedule registry and cancel the home scope.
2. If the agent still owes, report `Failed` (`EndedBeforeReporting`, or the engine's disconnection).
3. `Nursery::dismiss_all` ends every helper and joins its thread, collecting teardown failures.
4. A live engine found disconnected records `EngineDisconnected`; a live engine is retired once, an uncertified end recorded as `TeardownFailed`. A lost engine was retired by `Agent::lose`.
5. The thread's terminal guard publishes `Died` with the failures, then queues `Join` for the parent; the human receives none. A panic reports `Failed` through the surviving address.
6. On unwind `Agent::drop` skips teardown, and the field order cancels the home and joins the helpers, so no thread is orphaned.

## See also

[[design/agents|agents]], [[map/exarch/agent|agent]], [[internals/cancellation|cancellation]], [[internals/signals-and-gestures|signals-and-gestures]], [[internals/session-record|session-record]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[invariants/a-cancellation-is-not-a-message|a-cancellation-is-not-a-message]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
