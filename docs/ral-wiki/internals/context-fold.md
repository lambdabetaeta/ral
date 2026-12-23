---
verified_at_commit: c4651e40e
verified_at_date: 2026-12-22
anchors: [Context::step_transcript, transition, Context::in_flight, Context::resolve_cut, Context::plan_forced_eviction, Table::frontier, Context::linked, AgentLog::prepare_inheritance, Context::fork_seeds, LocusReader, inflight::evidence]
---

# The context is one table folded from the record

**The context fold tracks call debt and builds the turn table; evictions are laminar spans, and requests are rendered from the frontier.** The argument is [[design/context|context]]; the seam that appends the records is [[internals/session-record|session-record]].

## 1. Records build the table

`Context` folds only `Transcript` records; control, display and forensic records pass through it untouched.

- `UserPrompt`, `Import` and `AssistantMessage` each open a turn under the id they carry. A turn has a `Role` (`user` or `assistant`) and a `TurnKind` (`own`, `import`, `inherited`).
- `Steering` and each `ToolResult` extend the newest turn. A result contributes one tool response.
- `ToolDispatched` marks the front pending call by its locus without taking space in the turn, its byte count or the provider request.
- `System` sets the prompt every request goes out under and enters no message. `Inherited`, `Evicted`, `Rewound` and `Cleared` open no turn.
- Ids are minted by the log as the newest row's id plus one (`next_id`), never chosen by a caller. Departed and withdrawn rows are kept, so no id recurs.

## 2. One step admits, then applies

- `Context::step_transcript` admits a record before applying it. One partial `transition` both admits a transcript record and supplies its next sequencing state, live and during replay. `Log::append` checks a line's transcript rows against the context it is given before writing, and folds them into it after.
- An assistant message supplies distinct, nonempty call ids in order. The state holds the unanswered suffix and at most one dispatch locus. Only the front call can dispatch or receive a result; a result pops it and clears the dispatch. The last result unblocks the next turn ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).
- The context refuses a record the sequencing automaton does not admit, a prompt, import or assistant message under an id the log has passed, a steering line with no turn, a record extending a turn that has left, a `Rewound` anchor that is unknown, withdrawn or inside an eviction, and an `Evicted` that `resolve_cut` refuses.
- Inheritance is not an ordinary transcript transition. It installs seeds only on a witnessed birth (below).

## 3. The table

- `Table` holds every turn in id order and every `Eviction { span, note, by }` in creation order. Neither is ever removed.
- Each item carries a `Location`, stamped as it departs and never derived: `Resident`, `Evicted(span)` of its holder, or `Withdrawn`.
- `Table::evict` stamps every resident turn and eviction within the new span `Evicted(span)` and pushes the new eviction resident; an item already departed keeps its holder. `Table::withdraw(from)` stamps every turn from `from` on, and every eviction opening there or later, `Withdrawn`, whatever held it.
- The holder is the smallest later eviction covering the item. Laminarity makes it final: any later cover contains that one whole.
- `Table::frontier` is the resident items in id order, and `Table::items` every item by `from`, a wider span first, a later eviction first, a turn last. Both are built on call and memoised nowhere.
- A departing turn's body becomes a `Pointer` to the agent and record loci that first supplied it, preserving its original source across later forks.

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
- The soft line, `pressure_due`, lies one reserve before the trigger. Crossing it raises the pressure reminder once per excursion, naming the span a forced eviction would take, so the model can evict first with `EditAuthority::Model`. The reminder rides the steering that follows a tool batch.

## 6. Render and read-back

- `Context::rendered_for` flat-maps the frontier: a turn yields its resident records as messages, an eviction one user message from `render_eviction`. A turn interrupted short of a reply renders as it lies.
- It leaves out the thoughts that the model asked can't read, and for a Claude those of every turn that an eviction or another system prompt came before since it was written ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]).
- `render_eviction` is the sentence naming the span, the note `Debug`-quoted so it adds no line, and the read-back line naming `exarch-transcript` `read`, `index` and `grep`.
- `history_bytes` sums per-turn weights and eviction message sizes without rendering a turn; `context_survey` reports it beside the rows.
- A read or search locates the turns before reading the file. Each read, search or live inheritance pass needs at most one read-only `LocusReader` of the run log. It reads the locus's line alone and checks byte range, seal, slot, source agent and transcript kind on dereference. Unreadable evidence is a refusal, not an omitted turn.
- `readable` refuses a turn never recorded and the unclosed turn. `grep` skips the unclosed turn and returns a bounded prefix of hits in index order, notes included.

## 7. Forks and withdrawal

- `Inherited` is the first transcript row of a fork's birth. `Line::apply` compares the entire table of links and evictions with the actor's folded context, including evicted and withdrawn rows. A pointer cannot prove its own line number on read-back; exact equality at each birth proves ancestry inductively from the original rows. A transitive ancestor's turn can be inherited, an unrelated agent's cannot.
- `AgentLog::prepare_inheritance` takes the linked turns and evictions from the context in memory, with `Context::fork_seeds` as the records: each resident turn cut to the prefix that owes no results. It reads no file and cannot fail. `Replay::accept` derives the same seeds from the actor's folded context, and `Context::born` opens a newborn's from its own rows and them, live and replayed alike. The seeds keep their original timestamps; a dangling batch and its partial results never enter the child's request.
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
