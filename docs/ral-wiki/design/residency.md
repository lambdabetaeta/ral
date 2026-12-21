# Residency: what a session holds

**Residents have kind-specific identities, capabilities, leases and probes; management surfaces are projections, not a fused registry.**

- **Identity** is an id with an owner edge into the session's tree: the agent tree, the shell that spawned a worker, the agent that armed a schedule. Cancellation cascades along owner edges.
- **Capability** is the typed value that reaches and controls the resident. Capabilities differ by kind and are never flattened into one type.
- **Lease** bounds its life: a clock, an idle limit, a renewal signal, or none, in which case its owner's end is the bound.
- **Probe** is what it costs now, a row in the `/resources` fold ([[invariants/every-accumulator-has-a-probe|every-accumulator-has-a-probe]]).

## The kinds

| kind | capability | lease | probe rows |
|---|---|---|---|
| workers | a handle value, held by the binding that received it from `spawn` or `watch` | the owner's end; exarch caps live workers and reaps settled results | `workers.running`, `workers.settled` |
| bindings | a top-level name | lapses after a fixed number of source runs without a mention ([[internals/binding-leases|binding-leases]]) | `bindings.count`, `bindings.leased`, `bindings.largest_bytes` |
| agents | the agent's name, resolved by the host | a resting helper may end at its idle limit; a root has none | `agents.idle` |
| schedules | the schedule's label | consumed by a one-shot fire, removed explicitly or retired with the owner's control state ([[design/agents|agents]]) | none: listed only by `exarch-schedules` |
| processes | a collector's watch or group handle; a pid is a label, never a capability ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]) | the run's end, or the session's for a populated domain | `remnants` |

Each kind keeps its own representation, locks and home: workers beside core's handles ([[internals/workers|workers]]), agents and schedules in exarch ([[design/agents|agents]]).

## Residents and accumulators

- **A shared record need not imply a shared registry.** One decision can preserve facts about agents and bookings together without identifying their live capabilities or their leases.
- **A durable fact is not a resident.** A closed helper's status can remain readable after its thread and engine are gone. Recovering a booking restores a fact and permits a fresh timer, not the timer that ran before the cut ([[internals/resume|resume]]).
- **An accumulator is not a resident.** A scrollback, the bus or a mailbox can be measured and bounded but not reached by id. Both are probed; only residents are listed and cancelled.

## Grades of independence

Residents are graded by independence from the session. The order is partial: two residents at one grade may have incomparable capabilities.

| grade | population | left by |
|---|---|---|
| 0, foreground | the run in progress | completion, the wall, interrupt |
| 1, session-bound | workers, agents, schedules, bindings, a command's remnants | completion, `cancel`, the owner's end, the session's end |
| 2, survives exit | `detach`ed processes | outside the session's story |

- ral does not suspend, so a stopped child is never a resident ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]).
- The detached grade has no capability: its receipt's pid is a label ([[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

## Remnants

**A guest command's remnants are the one session-bound population without a capability** ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

- Identity is the command and its domain, a leaf of the session's cgroup; there is no lease, so the session's end kills them; the probe is the domain's `pids.current`.
- No verb lists or kills a remnant. A remnant survives a later `cancel` of the worker that ran its command, the one break in hereditary cancellation ([[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).

## The folds

- **list** projects the kinds into one table, each in its own designator namespace, so kinds never collide.
- **warn** is the exit story: the REPL's teardown names every worker still running, since it dies with the process.
- **cascade**: ending an agent reaches its helpers by scope ancestry; teardown joins helpers before retiring the engine and its loose workers.
- **probe** is the `/resources` projection, over residents and accumulators alike.
- No fold renews a lease: interest is naming a resident through its capability, never scanning past it ([[invariants/a-lease-is-renewed-by-mention-alone|a-lease-is-renewed-by-mention-alone]]).

## Rejected

- One registry, one lock order, one capability type: the substrates differ (thread and result channel, agent tree and mailbox, schedule and wakeup), and fusing them erases that difference.
- Accumulators as residents: a scrollback has no capability, and inventing one for uniformity would be false.

## See also

[[internals/workers|workers]], [[design/agents|agents]], [[internals/binding-leases|binding-leases]], [[map/exarch/agent|agent]].
