---
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [Context::step, Context::resolve_cut, Context::plan_forced_eviction, Table::evict, Table::withdraw, Table::frontier, render_eviction, Location::Evicted, Eviction, Span, forced_eviction_due, suffix_keep_budget]
---

# The context is one table folded from the record

**The context is one table folded from the record: turns are opened by protocol records, evictions are laminar spans resolved by the cut planner, and the request is rendered from the frontier.** The argument is [[design/context|context]]; the seam that appends the records is [[internals/session-record|session-record]].

## 1. Records build the table

`Context` folds only `Transcript` records; control, display and forensic records pass through it untouched.

- `UserPrompt`, `Import` and `AssistantMessage` each open a turn under the id they carry. A turn has a `Role` (`user` or `assistant`) and a `TurnKind` (`own`, `import`, `inherited`).
- `Steering` and `ToolResults` extend the newest turn. `Steering` is admitted wherever a prompt is ([[invariants/an-exchange-ends-ready|an-exchange-ends-ready]]).
- `System` sets the prompt every request goes out under and enters no message. `Inherited`, `Evicted`, `Rewound` and `Cleared` open no turn.
- Ids are minted by the log as the newest row's id plus one (`next_id`), never chosen by a caller. Departed and withdrawn rows are kept, so no id recurs.

## 2. One step judges, then applies

- `Context::step` judges a record before it applies it. Replay and live authorship share one judge, so a hand-edited or foreign log is refused by the rules that wrote it, and resume needs no separate validator.
- The judge refuses a record the sequencing automaton does not admit, a prompt, import or assistant message under an id the log has passed, a steering line with no turn, a record extending a turn that has left, a `Rewound` anchor that is unknown, withdrawn or inside an eviction, and an `Evicted` that `resolve_cut` refuses.
- A link is judged for its position and content ([[invariants/a-log-inherits-only-at-its-opening|a-log-inherits-only-at-its-opening]]): rows in id order, eviction ends among the rows, evictions laminar, every row's `Location` agreeing with them.
- `step_live` refuses a link outright. `step_transcript`, the replay path, reads the parent's records before installing the link and mutates nothing if that read fails.

## 3. The table

- `Table` holds every turn in id order and every `Eviction { span, note, by }` in creation order. Neither is ever removed.
- Each item carries a `Location`, stamped as it departs and never derived: `Resident`, `Evicted(span)` of its holder, or `Withdrawn`.
- `Table::evict` stamps every resident turn and eviction within the new span `Evicted(span)` and pushes the new eviction resident; an item already departed keeps its holder. `Table::withdraw(from)` stamps every turn from `from` on, and every eviction opening there or later, `Withdrawn`, whatever held it.
- The holder is the smallest later eviction covering the item. Laminarity makes it final: any later cover contains that one whole.
- `Table::frontier` is the resident items in id order, and `Table::items` every item by `from`, a wider span first, a later eviction first, a turn last. Both are built on call and memoised nowhere.
- A departing turn's body becomes a `Pointer` (the session id and the `Locus` of each record) to the file that first recorded it: its `origin` if it has one, else this log.

## 4. The cut planner

`Context::resolve_cut(span)` is the one statement of what a cut may take, used by the writer (`AgentLog::evict`) and the judge. The model's `exarch-context` `evict` runs inside its own tool batch, so `resolve_cut` is its only gate.

- Both ends are recorded and not withdrawn.
- The unclosed turn is not within the span ([[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]]).
- Neither `from` nor `to + 1` lies strictly inside an eviction ([[invariants/evictions-nest-or-are-disjoint|evictions-nest-or-are-disjoint]]). The refusal names the whole span to evict instead.

`Context::plan_forced_eviction(keep)` answers the span a forced eviction takes, or `None`.

- It walks the frontier back from the second-newest item, adding bytes to the newest item's, until the total exceeds `keep`; the span runs from the frontier's first item through that one.
- A prefix with no material item, or whose only material item is one eviction, plans nothing. A turn is material if it holds records; an eviction always is. A prefix holding two evictions plans their merge.
- A withdrawn run may lie inside the span and stays withdrawn.

## 5. When the gauge cuts

- `deliberate` weighs the context at the top of every round-trip. `must_force_evict` is true when the provider's last input-token count, if no edit has made it stale, has grown into the reserve: `forced_eviction_due(used, window)`, the reserve being 15% of the window with a floor of 16 384 tokens. With an unknown window it is true at 500 KiB of `history_bytes`.
- `force_eviction` runs only when `can_evict` (the same predicate as `is_ready`) holds and a plan exists. It records `Evicted` by `EditAuthority::Harness` with the planned span, using `suffix_keep_budget`: half of `history_bytes`.
- A provider overflow error triggers one `force_eviction` and one retry; a second overflow in a row is returned.
- The soft line, `pressure_due`, lies one reserve before the trigger. Crossing it raises the pressure reminder once per excursion, naming the span a forced eviction would take, so the model can evict first with `EditAuthority::Model`. The reminder rides the steering that follows a tool batch.

## 6. Render and read-back

- `Context::rendered` flat-maps the frontier: a turn yields its resident records as messages, an eviction one user message from `render_eviction`. A turn interrupted short of a reply renders as it lies.
- `render_eviction` is the sentence naming the span, the note `Debug`-quoted so it adds no line, and the read-back line naming `exarch-transcript` `read`, `index` and `grep`.
- `history_bytes` sums per-turn weights and eviction message sizes without rendering a turn; `context_survey` reports it beside the rows.
- A read or search is located under the session lock and read after it is released. `LocusReader` checks the sealed sum of each addressed line before parsing it, so a range whose bytes differ from what was measured, such as an edited log, is refused.
- `readable` refuses a turn never recorded and the unclosed turn. `grep` skips the unclosed turn and returns at most 100 hits, in `index` order, notes included.

## 7. Forks and withdrawal

- `Context::linked` yields one row and `Pointer` per turn for a fork's `Inherited` record; `Table::install` takes each row's location from it and derives each eviction's as the fold stamped it.
- `read_seeds` reads each resident row back through its pointer and keeps its admissible prefix, so no dangling tool call of the parent's spawning batch reaches the child.
- `Rewound { anchor }` is `withdraw(anchor)` and `Cleared` is `withdraw(0)`. `rewindable` refuses an anchor inside an eviction; the state automaton then rests where the newest resident turn leaves it.

## See also

[[design/context|context]],
[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]],
[[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]],
[[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]],
[[map/exarch/agent|agent]],
[[map/exarch/builtins|builtins]].
