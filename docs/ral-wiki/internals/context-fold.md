---
verified_at_commit: 4c4ba29b6
verified_at_date: 2026-12-23
anchors: [Context::step_transcript, transition, Context::in_flight, Context::resolve_cut, Context::plan_forced_eviction, Table::frontier, Context::born, Table::inherited, LocusReader, inflight::evidence]
---

# The context is one table folded from the record

**The context fold tracks call debt and builds the turn table; evictions are laminar spans, and requests are rendered from the frontier.** The argument is [[design/context|context]]; the seam that appends the records is [[internals/session-record|session-record]].

## 1. Records build the table

`Context` folds only `Transcript` records; control, display and forensic records pass through it untouched.

- `UserPrompt`, `Resumed` and `AssistantMessage` each open a turn under the id they carry. A turn has a `Role` (`user` or `assistant`) and a `TurnKind` (`own`, `resumed`, `inherited`). `Resumed` asks for no reply.
- `Steering`, `Notice` and each `ToolResult` extend the newest turn. A result contributes one tool response.
- `Notice`, a preface and a resume's note are exarch's own words, and render as system messages ([[invariants/only-exarchs-own-words-take-the-system-voice|only-exarchs-own-words-take-the-system-voice]]).
- `ToolDispatched` marks the front pending call by its locus without taking space in the turn, its byte count or the provider request.
- `System` sets the prompt every request goes out under and enters no message. `Evicted`, `Rewound` and `Cleared` open no turn.
- Ids are minted by the log as one more than the last given out (`next_id`), never chosen by a caller, so no id recurs. A newborn counts on from its actor's last.

## 2. One step admits, then applies

- `Context::step_transcript` admits a record before applying it. One partial `transition` both admits a transcript record and supplies its next sequencing state, live and during replay. `Log::append` checks a line's transcript rows against the context it is given before writing, and folds them into it after.
- An assistant message supplies distinct, nonempty call ids in order. The state holds the unanswered suffix and at most one dispatch locus. Only the front call can dispatch or receive a result; a result pops it and clears the dispatch. The last result unblocks the next turn ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).
- The context refuses a record the sequencing automaton does not admit, a prompt, resume or assistant message under an id the log has passed, a steering line or notice with no turn, a record extending a turn that has left, a `Rewound` anchor that is unknown, withdrawn or inside an eviction, and an `Evicted` that `resolve_cut` refuses.

## 3. The table

- `Table` holds every turn in id order and every `Eviction { span, note, by }` in creation order. Neither is ever removed.
- Each item carries a `Location`, stamped as it departs and never derived: `Resident`, `Evicted(span)` of its holder, or `Withdrawn`.
- `Table::evict` stamps every resident turn and eviction within the new span `Evicted(span)` and pushes the new eviction resident; an item already departed keeps its holder. `Table::withdraw(from)` stamps every turn from `from` on, and every eviction opening there or later, `Withdrawn`, whatever held it.
- The holder is the smallest later eviction covering the item. Laminarity makes it final: any later cover contains that one whole.
- `Table::frontier` is the resident items in id order, and `Table::items` every item by `from`, a wider span first, a later eviction first, a turn last. Both are built on call and memoised nowhere.
- A turn names the agent that recorded it, in every lineage that holds it. A departing turn's body becomes the loci of its records.

## 4. The cut planner

`Context::resolve_cut(span)` is the one statement of what a cut may take, used in preparing the write and in checking its record. The model's `exarch-context` `evict` runs inside its own tool batch, so `resolve_cut` is its only gate.

- Both ends are recorded and not withdrawn.
- The unclosed turn is not within the span ([[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]]).
- Neither `from` nor `to + 1` lies strictly inside an eviction ([[invariants/evictions-nest-or-are-disjoint|evictions-nest-or-are-disjoint]]). The refusal names the whole span to evict instead.

`Context::plan_forced_eviction(keep)` answers the span a forced eviction takes, or `None`.

- It walks the frontier back from the second-newest item, adding bytes to the newest item's, until the total exceeds `keep`; the span runs from the frontier's first item through that one.
- A prefix with no material item, or whose only material item is one eviction, plans nothing. A turn is material if it holds records; an eviction always is. A prefix holding two evictions plans their merge.
- A withdrawn run may lie inside the span and stays withdrawn.

## 5. When the gauge cuts

- Before a provider round trip, the gauge checks whether the last input-token count has grown into the reserve, unless an edit has made that count stale. With an unknown window it uses the size of the rendered history without rendering it.
- Forced eviction runs only at a ready boundary with a usable span. It records the span as a harness edit.
- A provider overflow error triggers one `force_eviction` and one retry; a second overflow in a row is returned.
- The soft line, `pressure_due`, lies one reserve before the trigger. Crossing it raises the pressure reminder once per excursion, naming the span a forced eviction would take, so the model can evict first with `EditAuthority::Model`. The reminder is a notice after a tool batch.

## 6. Render and read-back

- `Context::rendered_for` says when the agent began (`Started::began`), then flat-maps the frontier: a turn yields its resident records as messages, an eviction one user message from `render_eviction`. A turn interrupted short of a reply renders as it lies.
- It leaves out the thoughts that the model asked can't read, and for a Claude those of every turn that an eviction or another system prompt came before since it was written ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]).
- `render_eviction` is the sentence naming the span, the note `Debug`-quoted so it adds no line, and the read-back line naming `exarch-transcript` `read`, `index` and `grep`.
- `history_bytes` sums per-turn weights and eviction message sizes without rendering a turn; `context_survey` reports it beside the rows.
- A read or search locates the turns before reading the file. Each read or search needs at most one read-only `LocusReader` of the run log. It reads the locus's line alone and checks byte range, seal, slot, source agent and transcript kind on dereference. Unreadable evidence is a refusal, not an omitted turn.
- `readable` refuses a turn never recorded and the unclosed turn. `grep` skips the unclosed turn and returns a bounded prefix of hits in index order, notes included.

## 7. Forks and withdrawal

- A birth line records that the child inherits, not what: a `/branch` always does, a helper if its `memory` is `mnemon`.
- `Context::born` opens the child's context with its actor's turns and evictions, departed ones included, as they stood before the line, and folds the child's own rows after them. Live it is lent the actor's context, in replay the one `Replay` has folded so far.
- A turn that still owes tool results stays behind, so no dangling batch enters the child's request. The child's ids start above it all the same ([[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]]).
- `Rewound { anchor }` is `withdraw(anchor)` and `Cleared` is `withdraw(0)`. `rewindable` refuses an anchor inside an eviction; the state automaton then rests where the newest resident turn leaves it.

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
