---
verified_at_commit: 1a800c9be
verified_at_date: 2026-12-22
anchors: [Fleet, Agent, AgentAddress, AgentMailbox::next, Run, Parent::terms, Dispatch, Agent::teardown, Agent::replace_engine, Host::try_hold, Registry::exit_root, AgentAddress::deliver_report]
---

# An agent's life

**An agent's joined thread lends mailbox items, commits their take-up, runs exchanges, and retires its children and engine after its life ends.** The design is [[design/agents|agents]]; the source map is [[map/exarch/agent|agent]].

## Ownership and lending

- The fleet owns the run, launch policy and recipe, location, name directory and the human's nursery. The attending thread owns the conversation, provider, helper nursery, timers, pins, staged reply and engine state. Neither the engine nor a frontend's consumption of the feed defines the life.
- An address holds immutable identity, home scope and an emitter on the run; it holds neither the attending agent nor its engine. An inspection borrows the agent's node, control state and desk under the run lock. A reply read clones the status and its line number, unlocks and waits for certification before exposing the value or failure. Roster and debt probes do not wait.
- The log's folds hold each agent's control state. A *desk* holds the volatile part of a living one: the payloads of posts not in a hand, helpers whose threads have ended, the exchange scope, rung timers, a rebind request and the loop's marks. There is one queue, in the order of the folded pending posts; joins are served first.
- Each operation is one critical section of the run lock, so a decision over a subtree reads the forest and writes its line without discovering or rechecking anything. No lock spans a sync, engine or provider call, or join ([[internals/session-record|session record]]).
- The owner's loop polls the run state and performs one act: lend an item, fire timers, settle a job, answer a rebind, expire, or park. It parks on the run's one condition variable, with no timeout except a resting helper's remaining idle limit, after certifying its own last line. It writes its marks only when they change, so parked owners do not wake each other for ever. Every append wakes every parked owner; a run has few and each poll is short.
- A lent item leaves its pending post in place and takes the payload off the desk. The desk is active until the owner asks for the next item, and dropping the hand returns the payloads of posts still pending. A take commits the consumed posts with their effect; lending alone consumes nothing. A recalled post cannot be taken.
- Taking admissible input at rest opens a job; a gated root consumes a release on that transition, not on loan. Parent admission refuses a peer message to a resting helper. Commands and reports can reach a resting mailbox without a gate release. A reserved seed has priority over rung timers at startup ([[internals/resume|resume]]).
- At a tool-batch boundary, due schedules are handled and admissible steering is taken before the next request. When no input may be taken, no helper owes, and no returning-agent schedule holds the job open, the mailbox settles it. A resting helper with no booking closes on idle expiry, deciding and writing under the one lock.

## Birth and reports

- Before committing a birth, reserve the name and prepare the selection, inheritance, fresh or marshalled engine, rendered prompt and parked thread. Failure here ends any engine already booted. A helper gets a nested home and one less spawn fuel; `/new` and `/branch` create human roots, not actor descendants. Only `/branch` inherits the actor's transcript among the hatch commands.
- Write the head with the initial helper task or the hatch command take on one line, and give the newborn its desk in the same critical section: the log never knows an agent the desks do not. Then bind its address and transfer its join handle to the nursery. Certify the line, attach, admit, install the engine and release the owner. A failed preflight publishes no birth; abandoning an appended birth before handoff cuts its human-root tree unless an orderly close already decided its end. Births and resumes share this rollback.
- A committed name remains reserved until both a certified close and local teardown. A cut or an ambiguous write is not a certified close. A retained closed helper on resume holds no reservation.
- A helper owes if it is answering a parent request or still has a parent post pending. A payment appends its status and the owed parent notice together, retiring the helper's schedules and wakeups in the same fold, then certifies. A pending parent post is still debt after clearing the answer to an earlier take ([[invariants/a-report-accompanies-the-debt-it-settles|report conservation]]).
- A parent's nursery keeps checking unjoined helpers for debt; reports from a helper joined in the meantime are still admitted within the current epoch. The `Join` notification itself carries no model input. A helper that finishes owing without a reply is nudged within a budget before being failed ([[invariants/a-returning-agent-returns-only-its-reply|reply by value]]).

## Calls and engine transitions

- `Dispatch` borrows the body and the address, never the dispatching engine. Its audit and worker births return before the owner probes the engine after dispatch. Background stages and workers do not inherit this enquiry handler ([[invariants/a-desk-never-reenters-its-transport|transport re-entry]]).
- A valid shell call records and certifies its dispatch before entering the engine, then records result and verdict together before the next call. An engine lost after a completed report cannot erase that result; loss before send and loss in flight make different claims. Repair of a surviving batch reads evidence, never re-executes the call ([[internals/context-fold|context fold]]).
- On an owner touch, replacement fences the old generation and withdraws queued surfaces, certifies `EngineReplacing` and prepares a successor from the current recipe and recorded narrowings. Once the location certifies the predecessor's end, install the successor if still admitted. A successful dispatch to a report resets the consecutive loss count. Replacement is not an epoch: context, helpers, schedules and pins stand.
- Terminal loss retires the engine once but leaves the life writable for batch repair. When that work returns, a helper closes orderly if it can, and a human root cuts its tree.
- `/clear` and rebind commit an epoch with the closure of its open descendants, fencing the generation in the same critical section. Clear refuses a helper answering a taken parent request, consuming the command and recording why; pending parent mail alone does not block it. Clear withdraws old context, schedules, reports, wakeups, stale surfaces and superseded helpers' messages, keeping unrelated mail. Rebind keeps life, context and bookings and changes the system prompt.
- A run-wide hold, refused while any agent has an item in hand, prevents new lends, not settlement of an open job. Rebind is for one in-process human root under that hold. It preflights the candidate recipe, then certifies the epoch and joins the old helpers before swapping engines. It stores the recipe only after a certified outgoing engine end; an uncertified helper teardown ends the root without undoing the epoch. Clear also swaps only after the predecessor's certified end and resets engine-local working state.

## Stop, end and teardown

- Stop addresses a job, not the life. It interrupts the exchange without ending helpers, armed bookings or loose shell workers; the frontend's job-scoped stop can also recall queued human input. A stopped job settles with `Stopped` if it owes an answer.
- `/close`, idle expiry and dismissal decide an orderly close. A self-close pays the closing agent's owed report; dismissal and supersession do not post descendant reports. A root or run cut is a distinct volatile seal. See [[internals/cancellation|cancellation]] for the order of certification, cancellation and joining.
- Teardown retires the mailbox and timers, joins helpers, then retires a live engine once. It does not append a report or flush the writer. Uncertified retirement after the seal is a teardown failure, not a durable status. The terminal path publishes `Died` with failures before queuing the parent's `Join`; the host joins the human roots and collects their failures.
