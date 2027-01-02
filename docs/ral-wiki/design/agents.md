# Agents

**An agent owns a conversation and a shell on one joined thread; agents in an exarchate share a record, not an execution.** The mechanism is [[internals/agent-lifecycle|agent lifecycle]].

## What an agent is

- A *location* makes and reaps the agent's engine, whether in-process or across a socket. Conversation and engine belong to the attending thread, but the engine's lifetime does not define the agent's. All engines of an exarchate live at one location; at a [[design/places|place]] a helper is born beside its parent.
- An address admits posts and publishes status; holding one holds neither the thread nor the engine. A frontend holds only addresses, through the agent directory.
- A human root answers to the human, not to another agent; a helper answers to the agent that launched it; a listener has a parent too, but returns nothing and stays quiesced (without work, though able to start again by itself) without limit, its events being its own mail ([[design/mcp|mcp]]). Birth assigns a spawn budget and whether the agent returns.
- Lives nest: the fleet contains the human roots, a parent's life contains its helpers', and a life contains its exchanges.

## Enduring facts

- Each agent's durable state is a projection of the log. Participants in one act share one decision, so a surviving prefix cannot separate a report from its parent notice or an epoch from the descendants it supersedes ([[internals/session-record|session record]]).
- A fresh engine takes the ceiling that the exarchate now has, and on it the narrowings recorded at the agent's birth. Replacement preserves the conversation; an epoch discards the old helpers, and `/clear` also withdraws the old context. `/new` and `/branch` start independent human roots under the launch ceiling; only `/branch` inherits conversation, not shell state ([[invariants/a-grant-is-decoded-where-it-lands|grants are decoded where they land]]).
- Restart reconstructs durable facts, not executions. Each open helper is reopened or else closed, a dismissed one still dismissed. Mail, schedules, pins and the model are restored; bindings and workers are not. Reconciling recorded input brings it into context without deciding to act on it; a new submission, an explicit `--continue`, or later live input is a separate choice ([[internals/resume|resume]]).

## Launched, not called

- **A launch does not wait for an answer from the child.** The launch is a tool call whose result must be supplied before the next model request; the child's reply may outlive the turn. The parent keeps working and awaits the typed reply by name, or lets a script do it.
- The child starts from a snapshot of the parent's shell (top-level bindings, working directory, environment; not the locals of a block) on its own mailbox, scopes and engine. The names in a prompt are text: the child's scripts read them, and a script is checked against its session's bindings, each with its scheme. A local has none, and a block captures only the names in its own code. Nothing the child does to its shell flows back; `reply` is the only return path. A live worker handle crosses only withheld ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).
- Memory is the launch's `type`: `amnemon` imports no history, so only the snapshot and the prompt cross; `mnemon` imports the parent's turns and gists and appends the prompt, sharing the provider's cache. Memory changes neither shell isolation nor authority.
- Selective delegation is data flow: bind what an await answers and name the binding in an `amnemon` child's prompt.
- A child's model is `inherit` or a `role` the human bound at launch; a role carries a provider, never a grant.
- Authority is one layer pushed at the spawn; depth is bounded by fuel ([[invariants/spawn-depth-is-bounded-by-fuel|spawn-depth-is-bounded-by-fuel]]). One `grant` field says it: at the root `--base` and `--restrict` differ, at a spawn both push a layer.

## Replying by value

- **A returning agent's value is the argument of its `reply`; prose is never scraped from a step** ([[invariants/a-returning-agent-returns-only-its-reply|reply by value]]). Helpers and the headless root return. A headless root answers its staged submission rather than owing a report to a parent.
- **A reply is paid where it is said**, in one line with its row on the screen: the parent has it before the batch is over, and no later Stop or crash takes it back. The rest of the batch still runs, then the exchange ends and the helper has quiesced, still addressable. A helper's later reply stands in place of the earlier, unless the parent has asked again in between; a headless run takes one. The parent awaits the value under the type it demands.
- A reply is a private post to the parent as well, so it can be read again on the board; if the board fails, it is paid all the same.
- **A post that tags the parent answers too**, if the agent's own turn made it after it took up the request ([[invariants/a-post-answers-only-a-request-its-author-had-taken|a-post-answers-only-a-request-its-author-had-taken]]). It pays when the job ends and not before, so a failure after "half done" is told as a failure; the parent has the notice at once, so that a question does not wait.
- Only helpers owe durable reports. Debts follow parent edges, so waits descend a finite tree. A peer's post creates no debt, since peer debts could form cycles.

## The board

**All agents of an exarchate share one board, where a post tells whom it tags** ([[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]]).

- `@name` tags an agent, `#word` a theme. Whoever is tagged gets a notice with the ID and the first two lines, as a telephone shows one, between two steps of its work or, once it has quiesced, as a job. So any agent may wake any other, and what a post says is read only by those who ask for it.
- A post is public, or private to those whom it tags ([[invariants/a-private-post-is-shown-only-to-whom-it-names|a-private-post-is-shown-only-to-whom-it-names]]). A parent's private post to its helper is a request, which is owed a reply; every other post is a note.
- One looks up what tags one, a theme, or all, twenty at a time and the newest first. A post may carry a value of first-order data, which its notice names and does not show.
- A name that nobody has refuses the post. So code that holds an `@` goes in the value, which is not searched for tags.
- The person reads the board, private posts too, and does not write on it. `/board` opens a dialog of it: all, a theme, an author or a thread ([[invariants/a-view-is-anchored-by-the-post-that-is-read|a-view-is-anchored-by-the-post-that-is-read]]).

## A script waits

- **One waits by name, and only for a helper of one's own.** `` `await `` gives how the helper ended last, once it owes nothing: at once if it has replied, and after a follow-up the answer to that. A handle would die with the shell; a name stands in the log, also after a restart. Every wait goes one step down the tree, so no two agents wait for each other.
- **A worker may ask for what needs the fleet and the log alone**: `list`, `start` (`amnemon`), `stop`, `dismiss`, `await`, and the whole board. What needs the turn or the conversation stays in the foreground. So a whole workflow runs in one `spawn`, with `par`, `race` and `cancel` as its words, while the agent is quiesced or talks.
- **To wait for an answer is to be told of it.** While a script waits, the notice is offered to nobody, and the script takes it; the agent hears of the script's end, as of any worker's. A wait that is cancelled leaves the notice. An agent that returns keeps its notice: its job would else look finished between two stages.
- A helper that a worker starts lies under what the worker lies under. It outlives the script; a `/clear` closes it, and the worker of the old shell can then start nothing.
- Esc ends a wait in the foreground, and leaves a worker's alone as it does every loose worker.

## Harness acts are builtins

- **The shell is the model's only effectful tool** ([[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]]). Spawning, posting, scheduling, pinning and replying are ral builtins that enquire of the host.
- `exarch-agents` offers `list`, `start`, `listen`, `stop`, `dismiss`, `reply` and `await`. `stop` reaches any descendant; `dismiss` takes only one's own helper. The roster shows every living agent of the exarchate, so that one finds whom to tag; a listener is listed, and may not be tagged.
- `exarch-board` offers `post`, `post-value`, `browse` and `read`.
- `exarch-schedules`, `exarch-pins` and `exarch-context` are the other families ([[design/pins|pins]], [[design/context|context]]). `exarch-config` asks the person for a change of the config ([[design/exarch-config-dir|exarch-config-dir]]). `mcp-list` and `mcp-call` enquire of the host too, but act on the world ([[design/mcp|mcp]]).

## Names

- **A name is an agent's only model-facing identity** ([[invariants/a-name-is-never-freed|a-name-is-never-freed]]). The model chooses it at `start` and addresses the agent by it thereafter, and no name is used twice in a session: whoever wants to go on with a helper posts to it. The first agent is `exarch`. A name ends in a letter or a digit, as a tag does.
- Schedule labels are a separate namespace, so a call aimed at the wrong family fails loudly.

## Stop, dismiss, end

- **Stop ends an exchange, dismissal all that an agent does, end its life.**
- Stop (Esc, Ctrl-C, Synod's Stop, SIGINT, `exarch-agents stop`) is a row of the log, and cancels what the agent has in hand: the exchange of a job, or a command that the person asked for, which he alone stops. Helpers, wakeups and loose workers survive and can start it again ([[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]]).
- Dismissal (`/dismiss`, `exarch-agents dismiss`) takes an agent and all below it. What they do is cut, what they owe fails, their shells end with their background jobs, and none starts by itself. Each keeps its name, conversation, wakeups and pins.
- Only a post ends a dismissal: the person's, or one of the parent's unless the person dismissed it ([[invariants/a-dismissed-agent-starts-only-by-a-post-that-may-wake-it|a-dismissed-agent-starts-only-by-a-post-that-may-wake-it]]). It leaves a quiesced agent with mail and no shell, and the next exchange makes one.
- An orderly end is a durable decision, and for good. A helper that has had no work for its idle limit (five hours by default), quiesced or dismissed, ends so: a thread for every helper ever started would cost too much. A person's own agents and listeners have no limit.
- A scope cut only ends the running instance, so a crash, host shutdown or recording failure leaves a prefix from which open lives can be restored.
- Cancellation travels on scopes, never as a message ([[invariants/a-cancellation-is-not-a-message|cancellation is not a message]], [[internals/cancellation|cancellation]]).
- A job is a recorded busy period, not a scope: it opens when a quiesced agent accepts an input and settles when nothing is queued and nothing is owed, or, once stopped, next of all, though helpers work on; a helper's report then opens another.

## Schedules

- **A wakeup schedules the agent, not a worker: the agent's own loop, when a booking in the log falls due, posts its prompt to its mailbox and takes it at a turn boundary.** A spawned worker yields a value the runtime observes; a wakeup yields a prompt the model acts on.
- A trigger is a five-field cron expression in the host's timezone, naming the instants whose local reading matches (a repeated hour fires twice, a skipped one not at all), recurring, or `after <n><s|m|h|d>`, one-shot. Cron because a resident agent's schedules are calendar-anchored and models write cron fluently. The harness also books a one-shot at an instant, to resume a root after a provider reset; the model cannot spell it.
- Events of an MCP server are no booking: they reach the agent born to listen to them ([[design/mcp|mcp]]).
- A label is required and unique among live schedules. A booking keeps its identity across fires but not across removal and reuse. A booking's origin, not its label or trigger, says whose it is; the model cannot replace or remove the harness's reset booking. Every agent with tools may schedule its own wakeups.
- A conversing agent's schedules may open a later job. A returning agent's bookings can hold its job open; a helper's answer or failure, a close or `/clear` retires them; a stop or a dismissal leaves them, also those of a helper that owed an answer, and a dismissed agent's do not fire. `/status` lists every agent's but a dismissed one's. On restart, bookings survive, and missed occurrences coalesce into input for the recovered conversation ([[internals/resume|resume]]).

## Rejected

- Tagged prose in the prompt queue as the child's report: tags are forgeable text, and every consumer would parse prose. The report is a typed message rendered to text only for the model.
- A bespoke trigger language (`every`, `daily-at`): a novel surface the model fumbles, weaker than cron at calendar cases.
- A timer that runs ral code: that is `spawn`, a worker producing a value.

## See also

[[internals/agent-lifecycle|agent-lifecycle]], [[map/exarch/agent|agent]], [[design/exarch-architecture|exarch-architecture]], [[design/engine-protocol|engine-protocol]], [[internals/signals-and-gestures|signals-and-gestures]].
