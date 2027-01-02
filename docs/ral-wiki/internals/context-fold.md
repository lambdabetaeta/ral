---
verified_at_commit: e32be66d3
verified_at_date: 2027-01-02
anchors: [Context::step_transcript, transition, Context::in_flight, Tree::gisted, Tree::fold, Tree::withdraw, Context::copied, Context::halving, Agent::due_fold, judge, Context::outline, Context::rendered_for, Context::born, LocusReader, inflight::evidence]
---

# The context is one tree folded from the record

**The context fold tracks call debt and builds a tree of turns and gists; a gist waits until a fold reaches it, and requests are rendered from what the folds have shown.** The argument is [[design/context|context]]; for how records are appended, see [[internals/session-record|session-record]].

## 1. Records build the tree

`Context` folds only `Transcript` records; control, display and forensic records pass through it untouched.

- `UserPrompt`, `Resumed` and `AssistantMessage` each open a turn under the id they carry. A turn's `Kind` is fixed as it opens: `Person`, `Message` (another agent, a worker, a wakeup, a resume) or `Own`. `Resumed` asks for no reply.
- `Steering`, `Notice` and each `ToolResult` extend the newest turn. A result contributes one tool response.
- `Briefed` carries the host's word, extends the newest turn and renders as a notice does, and no view shows it. `Context::briefed` is the newest among the turns still sent, those under a shown gist or rewound away not counted; before each request the agent adds the host's brief unless that is it.
- `Looked` and `Attached` extend the newest turn with a `Picture`, which renders as a user message. `resident_messages` puts a turn's `Looked` ones after its last answer; an `Attached` one stays after the row of its message. A `UserPrompt` or `Steering` without words adds no message.
- `Notice`, `Briefed` and a resume's note are exarch's own words, and render as system messages ([[invariants/only-exarchs-own-words-take-the-system-voice|only-exarchs-own-words-take-the-system-voice]]).
- `ToolDispatched` marks the front pending call by its locus without taking space in the turn, its byte count or the provider request.
- `System` sets the prompt every request goes out under and enters no message. `Gisted`, `Folded`, `Rewound` and `Cleared` open no turn.
- Ids are minted by the log as one more than the last given out (`next_id`), never chosen by a caller, so no id recurs. A newborn counts on from its actor's last.

## 2. One step admits, then applies

- `Context::step_transcript` admits a record before applying it, except a list of gists, which is judged as it is taken (§3). One partial `transition` both admits a transcript record and supplies its next sequencing state, live and during replay. `Log::append` checks a line's transcript rows against the context it is given before writing, and folds them into it after.
- An assistant message supplies distinct, nonempty call ids in order. The state holds the unanswered suffix and at most one dispatch locus. Only the front call can dispatch or receive a result; a result pops it and clears the dispatch. A `Looked` is admitted only while a dispatched call is in flight, an `Attached` wherever a steering line is, and neither moves anything; a turn keeps no dispatch, so `resting` passes over pictures. The last result unblocks the next turn ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).
- The context refuses a record the sequencing automaton does not admit, a prompt, resume or assistant message under an id the log has passed, a steering line or notice with no turn, a record extending a turn under a gist or not the agent's own, a `Rewound` anchor that is no turn or lies inside a shown gist, and a `Gisted` list with a fault.

## 3. The tree

- `Tree` holds the turns by id, each behind an `Arc` that a trial copy and a child share, and all together behind another, so that a list of gists costs no copy of the turns. It holds the gists by stretch, the wider first where two begin at one turn, with one index of them by their last turn and one of those that wait. Nothing holds anything else, so nothing recurses: a list decides how deep gists lie.
- One walk answers what a gist opens into, what is outermost and what is shown: over a stretch from the left, the widest wanted gist that begins at a turn stands for its turns, else the turn for itself.
- A gist keeps the wording that the context shows, if any, and every one given since, each with the turn it was given in, and the weight and times of its turns, fixed when it is put, since a turn under a gist grows no more. One whose newest wording is not shown *waits*, and one that shows none is seen through.
- `Tree::gisted` consumes the tree and takes a list into it, narrowest stretch first, or names every fault and leaves no tree: a stretch listed twice, an end that is no turn or the turn being written, a gist cut, more than 20 things to open into with stretches that would divide them. `Context` runs it for the writer, on a copy, and for replay, on its own tree, so the record holds no list that a live session could not have given. A context that refused a list is used no more.
- `Tree::fold(from)` shows the last wording of each gist that begins at `from` or later, and lets go of the records of the turns that it stops showing; those turns keep their loci, so a turn holds its records exactly while the context shows it as itself. A gist that begins before `from` waits on, also where it covers `from`.
- `intact` holds the turns before which nothing has changed since they were written. A fold takes out those from its place on, and a turn enters as it opens.
- `Tree::withdraw` refuses an anchor inside a shown gist. Else it drops the turns from the anchor on, the gists that begin there, and every waiting wording given in a turn that goes.
- For g gists, a record that lands on a turn costs O(log g), a list the nodes under its stretches, and a fold what is shown and what waits. Only a rewind, a birth, a read or a grep, and the check of a list, or of a line with several rows, before it is written may visit every gist.

## 4. Copied lines

- `Context::copied(keep, reader)` answers the gists that exarch gives when the agent gives none: over the oldest nodes that a fold would show, waiting gists among them, so many that the rest weighs no more than `keep` and no more than half, never the newest turn. It weighs the nodes as this reader would then be sent them, thoughts included where they are sent, and answers nothing where the request would not be smaller for it, both than it is and than the fold alone would leave it. It groups them by twenties, and the groups by twenties, until one gist stands over all.
- A copied text is the newest prompt in its stretch by a person, else by another agent, then the opening lines of the other nodes, oldest first. It never carries a tool's result, and its message says that it is copied. What exarch said of a worker, its name and how it ended, is such a line. The fold that copies also records a note for people, with the stretch and its times.
- A turn keeps its prompt's first 1,000 bytes, or its reply's opening line, for this and for the views.

## 5. When it folds

- Before each request `Agent::due_fold` says from which turn to fold, if from any. With the cache lost that is the first, where anything waits; else `Context::halving` walks the outermost nodes from the newest back, and answers the oldest waiting gist from which on a fold leaves at most half. One fold is enough: from its place on nothing waits any more, and an older gist that did not halve halves still less once less stands behind it.
- Then `judge` decides from numbers alone: nothing, nudge or copy. The numbers are the window (128K where none is known, until a refusal teaches it), what the context holds, and what showing every waiting gist would leave (`Reading::after_fold`).
- There is one measure (`Body::reading`): the bytes of the request this reader would be sent now, or after a fold (each picture as `picture::message_bytes` counts it, four bytes to each of 4,784 tokens, not its base64), at the rate of the last request it counted (`Gauges::rate`; a quarter before there is one). Where nothing was added since the count, that is the count itself; what was added or taken away since is in it, so no count goes stale. A count of more than the request sent is no measure of it: a service that searches reads the context again and may bill every reading, so a reply that searched is counted as spent and leaves the rate as it was (`Usage::measured_input`). A count holds the tools too, and what the service adds of its own. Beside a long text that lies in the rate. Beside a short prompt it would make the rate absurd, so a rate is at most a token to two bytes, and what is over is taken to stay as it is (`TokenEstimator::counted`).

| | |
|---|---|
| the provider's cache is lost: the last request that was heard went under another account, model, route or effort, or longer ago than `Provider::cache_life` | fold all that waits |
| a gist waits from which on a fold at least halves what stands | fold from it |
| what the waiting gists would leave is past the *mark*, half the window or 200K tokens | nudge, and again with each tenth more |
| the context is past `forced_at`, a twentieth before the end and at least 16K tokens, but never before four fifths | nudge at once, twice at most; then fold all that waits, and copy where that leaves half the window |

- A cache entry's life is counted from the start of the request that wrote or read it, and the entry is there only once a reply has begun. So the clock is when the last request was sent that was heard: answered, or cut after a word of it came (`Delta::Spent`). One cut before that proves nothing, and the clock stays at the one before. The process keeps the time and the selection (`Gauges::request_answered`). Whatever edits the context, a fold, a rewind, a clear or a new system prompt, forgets the time, since the next request then has another beginning. Where none is known, as after a resume, the stamp of the newest reply's record serves, late by the length of an answer, and an edit after it leaves that empty too.
- A resume under another model than the last one chosen counts as a cache lost, as a switch does. The clock is read when a request is about to be sent, never in replay; one that went back counts as a cache lost.
- A conversing agent asks a Claude's service to keep the cache for an hour, since it may be quiesced (its work finished or stopped, though it can start again) between its requests; one that returns asks for five minutes. `Provider::cache_mark` alone decides, by service and model: the marks of a request, the cache's life and the price of its writes all follow from it.
- An excursion ends once the context is back at the mark, or lines were copied. Within one, a fold lowers the count from which the next tenth is reckoned.
- The nudge is two messages: a notice with the figures, the target of a fifth of the window or 50K tokens, and the rules, and a relayed table that quotes prompts. The table (`Context::outline`) has a row to each prompt with all that followed it, small neighbours sharing one, parts under a row of more than 20 things, and a line above the newest part that fits into the target. It shows recorded gists, so an agent is not asked for them twice.
- Past `forced_at`, and after a nudge there, one gist over everything is enough: where a stretch of the agent's would open into more than 20 things, exarch puts copied gists under it, in the same row of the record, and says so.
- An agent without tools is never nudged. One whose account is on hold is neither nudged nor copied for.
- A quiesced agent is asked for gists once, if nobody comes, before its cache expires. `IdleQuestion` holds where that stands. An exchange of somebody's leaves it `Due` since its end, whether it was answered or stopped, and `Quiet` if it failed: a provider that refused is not tried again unasked. The question makes it `Asking`, and its end `Quiet`, whatever the outcome; so does a look that finds it not worth asking. An exarchate opens `Quiet`, and input makes it so.
- The question falls due after five twelfths of the life that the cache had left when the rest began, and never where the service names no life. After an answer that is 25 minutes for a Claude and 12 for a GPT from 5.6 on, less a part of the time the answer took; after a stop with the cache 26 minutes old it is 14. If nothing was left, nothing is asked. So the question never comes at the moment of a stop.
- The agent must converse, hold a tool, be off hold and past one and a half times the target, with nothing queued, no helper owed and, under a gate, a release to open a job with. The mailbox's wait carries the time (`AgentMailbox::quiesced_with`, `Next::Wake`); the wall clock then says whether the cache still lives, so a machine that slept past it asks nothing.
- The question opens a turn of its own, so its table has no turn in hand: a prompt that was stopped is a row like any other, and the notice says that the last prompt was stopped.
- That exchange is a job like any other, but `IdleQuestion::Asking` bounds it: it ends when the agent stops calling, once a list brings the next fold down to the target, or after ten requests, so the agent may read, give gists and read again. A bound is needed since each request renews the cache; ten cached reads cost about what losing the cache would. Its commands run aside and can only enquire of `exarch-context` ([[invariants/an-exchange-nobody-asked-for-has-no-powers|an-exchange-nobody-asked-for-has-no-powers]]). Any post but a command cuts it at once (`LiveAgent::arrived`), as a cancelled exchange and not as a stop, and then has an exchange of its own. The context is not judged in it, so nothing is asked twice or copied for nobody, not even after an overflow. A failure is not repaired and a limit books no resume. The gists it leaves wait as any do.
- A provider's overflow error triggers one forced fold and one retry, and only if the request got smaller; a second overflow in a row is returned. The fold alone may do: it shows what waits, and leaves a Claude's thoughts behind. Where it leaves half the window or more, lines are copied, which leave at most the target beside them; and at most half of what is shown, since a refusal may come while our own estimate is still low. The retry goes out as it was weighed: the context is not judged again on the way. A request too large in bytes (`ProviderError::TooLarge`) takes the same road, but tokens say nothing of it, so lines are copied whatever share of the window the fold leaves.
- A new system prompt folds by itself, and so do a birth and a rebind. A change of the tools does not: the thoughts written under others stay behind, and nothing says that the cache is lost with them, so what waits goes on waiting.

## 6. Render and read-back

- `Context::rendered_for` says when the agent began (`Started::began`), then maps the shown nodes. `bytes_folded` weighs the nodes as a fold of everything would leave them, so what a fold would leave is known without making one. A turn yields its records as messages (`Reader::fit` naming the calls of another maker anew, and writing a line over each picture for a model that cannot see), a gist one user message that says when its turns ran (`Context::when`, from the first record of its turns to the last) and quotes its text on one line. A turn interrupted short of a reply renders as it lies.
- It leaves out the thoughts that the reader can't read, and for a Claude those written under other tools and those of every turn that is not intact ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]).
- A turn weighs its messages without thoughts: the views and the table show that weight, which must not depend on the model. No judgment rests on it.
- A read or a search locates the turns before reading the file, and needs at most one read-only `LocusReader` of the log. It reads a locus's line alone and checks byte range, seal, slot, source agent and transcript kind on dereference. Unreadable evidence is a refusal, not an omitted turn.

## 7. Births and rewinds

- A birth line records that the child inherits, not what: a `/branch` always does, a helper if its `memory` is `mnemon`.
- `Context::born` opens the child's context with its actor's turns and gists as they stood before the line, all folded, and folds the child's own rows after them. Live it is lent the actor's context, in replay the one `Replay` has folded so far.
- A turn that still owes tool results stays behind, so no dangling batch enters the child's request. The child's ids start above it all the same ([[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]]).
- `Rewound { anchor }` withdraws from `anchor`, `Cleared` from the first turn; the state automaton then rests where the newest remaining turn leaves it. The context holds nothing of what it takes away. The views and exports read the record.

## 8. Interrupted calls

- A pass over whole lines, bounded by the captured live or validated recovery cursor, witnesses the dispatch and gathers only later observations, changes and act rows of that actor. Deferred rows do not belong to its foreground call. The report counts omitted observations and changes but keeps every act. A birth's ID comes from the birth line itself; a message was posted, not necessarily delivered.
- A dispatch without a result proves neither shell entry nor completion. Its call may have run in part, and its processes may still run. Quiescence answers that call with qualified evidence, marks untouched calls unrun and keeps completed answers. It executes none of them and does not restore ephemeral acts.

## See also

[[design/context|context]],
[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]],
[[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]],
[[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]],
[[map/exarch/agent|agent]],
[[map/exarch/builtins|builtins]].
