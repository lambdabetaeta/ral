---
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [AgentMailbox, Txn, Mail, Agent::run, Agent::teardown, Parent::terms, Nursery, Loanable, Barrier, Host::try_hold, PARK_POLL, HELPER_IDLE]
---

# An agent's life

**An agent's life runs on its own joined thread: it attends its mailbox, holds its conversation and engine, posts and folds control commits, owes reports to its parent, and tears down only after its children and jobs.** The idea is in [[design/agents|agents]]; the files are in [[map/exarch/agent|agent]].

## The owner and its cell

- `Agent` is owned by the one thread that attends it. Its fields drop in the order that ends life: the mailbox (which cancels the agent's home scope), then the body's nursery (which joins helpers), then the engine, then the reserved name.
- The body holds the conversation (`AgentLog`, whose `Context` is a fold of the transcript), the provider client, the nursery, the schedule registry, pins, the staged reply and teardown failures. The engine and its generation sit beside it.
- The cell, under one mutex in `AgentMailbox`, holds the three control folds (`Mail`, `Schedules`, `Model`) and the queue of pending payloads. `AgentAddress` is the cloneable face of the cell; timers hold a `WeakAgentAddress`.
- A frontend, a parent or a timer reaches an agent only through its address. Retaining one retains neither the owner nor the engine.

## Control commits

A control commit is one line of the agent's log that steps the cell's folds. Only the record and bus modules construct one ([[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]]).

1. `AgentAddress::transact` locks the cell, runs a closure on a `Txn`, unlocks, then notifies. The closure never holds a guard out, and no transaction spans a provider request, a dispatch, a join or a `Context` access.
2. `Txn::post` is the only call that appends `Posted` and queues its payload. Every other commit prunes the queue to the posts `Mail` still holds, so at every unlock the queue equals `Mail::pending`.
3. The journal appends the line and steps the three folds in one call; a failed append steps nothing ([[internals/session-record|session-record]]).
4. A post or command from outside syncs the journal after the cell unlocks and before it is acknowledged. A failed sync answers `Refused::Unsynced`: queued, possibly already read, not certified.
5. A poisoned cell is a dead agent: the journal latches, the home scope is cancelled, posts answer `Refused::Ended`, and a helper tells its parent `Failed` itself, at most once (`Shared::failure_noticed`).
6. Only `Txn::report` takes a second cell lock: its fixed parent's, after its own. Debug builds panic on same-thread re-entry.

## Attending

`Agent::run` loops until the cell ends:

1. Publish `WaitingOnAgents` if a helper owes a report, else `Ready`; sync the journal.
2. `AgentMailbox::next` answers one of `Take`, `Command`, `Settled`, `Gone`, `Rung`, `Rebind` or `Ended`, in this priority: ended home, pending rebind, rung timer, then an admissible queued item.
3. Taking up any item, a command or `Gone` included, takes an `Activity` lease from the fleet's `Barrier` and keeps it until the owner next calls `next`.
4. With no item ready, a job open, no helper owing and no armed returning-agent schedule, `next` commits `JobSettled` under the lock that found the queue empty and answers `Settled`. Otherwise it parks for at most `PARK_POLL` and re-reads.
5. `Take` admits the input (`Agent::admit`), commits `JobOpened` if no job is open (its commit number names the job), and runs one exchange.

An exchange is one input through its continuations. After each deliberation the owner reads the debt before the queue and nudges within the repair budget; a nudge continues the exchange and never enters the queue. At a tool boundary the owner fires due schedules and drains the queue up to the first rewrite command, so human text and messages land in order. `Transient::ExchangeEnded` follows every exchange.

Admission decides which inputs may open a job at rest. Commands, `Child` and `Gone` are never held.

| `Admission` | at rest it admits |
|---|---|
| `Free` | any input |
| `Gated` | any input, once per release; the release is consumed by opening a job |
| `Parent { idle }` | human and parent input; a peer message to a resting helper is refused |

A resting `Parent` agent ends itself, cancelling its home with `TimedOut`, after `idle` with nothing admissible (`HELPER_IDLE`, overridden by `--helper-idle`). Reading, focus and probes do not renew it.

## Loans

A foreground shell call borrows the body: `Loanable::lend` moves it into a `Loan` for one dispatch and returns it on success and on unwind. The call's `ExarchDesk` reaches the body through that loan; after return a later enquiry answers `no desk`. A worker never reaches the call's desk: its enquiry answers `no desk`.

## Jobs and Stop

A job is the recorded busy period from `JobOpened` to `JobSettled`; it is not a cancellation scope.

- Input arriving mid-job opens no second job. A stale or absent job id does nothing.
- `AgentAddress::stop(job)` (TUI and Synod, through `Port::stop`) marks that job stopped, cancels the latest exchange with `Interrupted` and recalls queued human text, all under the cell lock. `stop_current` (the desk's `` `stop ``, SIGINT through `signals::face`) stops whatever job is open and leaves the queue.
- Stop leaves helpers, schedules and loose shell workers alone; further input may run inside the same stopped job, and a helper's report can wake the agent within it.
- Ending a life is separate: `AgentHandle::end`, `/close`, `Host::end`, a writer failure or a severed engine cancels the home scope with `Cancelled`. Homes nest, so a parent's end ends its helpers'.
- A job that settles while the agent owes its parent reports `Stopped` if it was stopped, otherwise the last outcome's reason, which is `NoReply` for a finish without `reply`.

## The hold and engine generations

- `Host::try_hold` takes the `Barrier` only while no lease is out and never waits. While the `Hold` lives no agent takes up an item, so no exchange or command runs and no engine is dialled; an open job may still settle. A parked owner sees the release at its next `PARK_POLL`.
- Synod gates each job across its folders' baseline and closing walks: a `Gated` root opens a job per release, and `Host::revoke` withdraws an unused one, answering `Busy` while an input that may open a job is in hand or a job is open ([[decisions/261125_hot-shared-folders|hot-shared-folders]], [[internals/a-folder-change|a-folder-change]]).
- `Host::rebind_engine` takes `&mut Hold`: the request waits in the root's cell and `next` answers `Rebind` before any item ([[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]]). `Agent::rebind` boots the new engine, renders and records the new system prompt, and only then dismisses helpers, swaps engines and stores the new recipe. Any earlier failure changes nothing; a log that refuses the prompt ends the root.
- `/clear` follows the same order: preflight the context, prepare an engine, dismiss helpers, commit `Cleared`, swap, retire the old engine, reset working memory and withdraw queued reports, wakeups and surfaces. Human text, messages and commands stay queued.
- Every swap advances the agent's generation. The engine's deferred sink stamps each worker batch with it, and `admit` drops a `Surface` input of an earlier generation.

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
2. A helper's `` exarch-agents `start `` refuses at zero fuel, builds the child's engine from the marshalled parent (in process through `IdentityTransport::child`, or from the factory attached with `Attach::child`) then opens the child's log under the same terms ([[design/engine-protocol|engine-protocol]]).
3. `Agent::launch` starts the thread, announces `Born`, queues the first input (a helper's `Input::Task`) and hands the agent over. A failed thread start tears the agent down on the caller.
4. The parent's `Nursery` adopts the helper's join handle. The human's children are adopted by the fleet's own nursery, which `Host::end` drains repeatedly so births racing the end are joined too.
5. `/new` and `/branch` are births of the human's children with fresh engines; `/branch` imports the transcript, not shell state. `Agent::resume` reopens a log, folds it, and commits one line that withdraws pending posts, settles an open job and retires schedules. Shell state, workers, pins and timers start empty; debt for input taken but unanswered survives.

## The report owed to a parent

Debt is `Mail::owes`: the agent returns, and either took up a parent's post since its last `Status` or has one pending. A helper owes from its task's post; a returning child of the human owes from a human post; a conversing agent owes nothing. Human input to a helper, peer messages and wakeups create none.

1. A job that settles owing, a `reply`, a failure or a teardown calls `Txn::report`, which commits `Status`, retires schedules and withdraws queued wakeups, then posts `Child` to the parent iff the agent owed, still holding its own cell.
2. After life ends the report withdraws every pending post, so an ended, reported helper owes nothing even before its `Gone` is joined.
3. The parent's `Rest::pending` is `Nursery::owing`: an unjoined helper that owes. The parent does not settle while it is true, so it cannot rest between seeing the debt and hearing the report.
4. `Gone`, the helper thread's last post, makes the parent join that helper without a model prompt. `Input::Child` reaches the model only for an adopted, unjoined helper.
5. A returning agent that finishes owing without a reply is nudged; past the budget its report is `Failed` ([[invariants/a-returning-agent-returns-only-its-reply|a-returning-agent-returns-only-its-reply]]).

## Teardown

`Agent::teardown` runs once; a repeat finds no engine and does nothing.

1. Clear the schedule registry and cancel the home scope.
2. If the agent still owes, report `Failed` (`EndedBeforeReporting`, or the engine's severance).
3. `Nursery::dismiss_all` ends every helper and joins its thread, collecting teardown failures.
4. Record `EngineSevered` if the engine was lost, then take the engine and end it once, recording `TeardownFailed` for an uncertified end.
5. The thread's terminal guard publishes `Died` with the failures, then posts `Gone` to the parent; the human receives none. A panic reports `Failed` through the surviving address.
6. On unwind `Agent::drop` skips teardown, and the field order cancels the home and joins the helpers, so no thread is orphaned.

## See also

[[design/agents|agents]], [[map/exarch/agent|agent]], [[internals/cancellation|cancellation]], [[internals/signals-and-gestures|signals-and-gestures]], [[internals/session-record|session-record]], [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[invariants/a-cancellation-is-not-a-message|a-cancellation-is-not-a-message]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
