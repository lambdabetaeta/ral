# The model's context is a fold of the record

**The model's context is a pure function of the session record: turns are its atom, an eviction removes one contiguous span and leaves a span-addressed residue the model can read back, and nothing is summarised.**

## Context and transcript

- The *transcript* is everything the lineage recorded; it is never rewritten, and `exarch-transcript` reads it. The *context* is the part of it the next request carries; `exarch-context` surveys and evicts it.
- Nothing stores the context. Replaying the record yields the context the live session had.
- **The system prompt holds what is true of the run, a message what was true at a moment.** The time an agent began is said once, in a message ahead of every turn, and the time of a resume in its note. So a resume finds the prompt it recorded, unless the build, the instructions or the grant have changed, and the provider's cache and the model's thoughts survive it.
- A turn that leaves the context is not deleted. Its records stay where they were written and the context keeps their address.
- An eviction's message is a function of its own record, with no clock and no unordered container, so between edits the request prefix is byte-stable and the provider's prompt cache holds.

## Evict, don't summarise

- When the context fills, the older turns leave and one *residue* stands in their place: a span of turn ids, the model's own note, and a line saying how to read the turns back. No provider call is made and the harness writes no text about the turns.
- A summary is a lossy rewrite that cannot be undone, and a summary of a summary drifts further. An eviction loses nothing: `exarch-transcript` returns the turns' records as written.
- The note is the model's, because only it knows what the turns were for. The harness never speaks in the model's voice, so a forced eviction carries no note and says so.

## Cut seldom and big

- The provider caches the longest unchanged prefix of the request, so an edit at message *k* rewrites everything from *k*. A Claude caches only where it is asked to: on Anthropic's own route at the system prompt and the last two messages, and behind OpenRouter by one mark on the whole request, which moves with its end and so leaves no shallower one to fall back on after an edit. An eviction costs that rewrite and, on a Claude, the thoughts from *k* on, which it refuses behind a changed prefix ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]).
- A forced eviction therefore takes one prefix, the older half of the context by bytes, and fires only when the context has grown into a reserve below the window. The newer half holds the work in hand, and keeping it cached is cheaper than reading it back.
- A warning one reserve earlier names the cut the harness would make, so the model can evict under its own note first.

## The turn is the atom

- A *user turn* is a prompt or an import's opening. An *assistant turn* is the assistant message, the tool results it called for, and any steering before the next request.
- Every tool call is answered at a turn boundary. A cut inside a turn would strand a call or its result, so no cut is finer than a turn.
- The context is weighed at every turn boundary, not once per prompt. An agentic run is one prompt followed by hundreds of turns; weighed per prompt, the work in hand could be neither cut nor afforded.
- **The newest turn survives structurally.** A forced eviction chooses among the older items only, so no budget, however small, makes it take everything. The turn being written is refused to every edit and read ([[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]]).

## One id space, and a departed turn keeps its address

- Turns take ids from one sequence minted by the log, monotone down the lineage: a rewind never reuses an id and a forked child's first id lies above its parent's. An id names exactly one turn in a lineage.
- Every tool result ends with `TURN: N`, the id of the turn it closes, so the model addresses the past without a survey.
- A child opens with its parent's table and evictions under the parent's ids. Its birth records only that it inherits; the turns stay where the parent recorded them ([[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]]).
- Read-back works for a turn however it left: evicted, withdrawn by `/clear` or `/rewind`, or inherited.

## An eviction is a span

- A span is `[from, to]` of turn ids, both ends inclusive, so the model writes `to: N` straight from a `TURN: N` stamp; one turn is `from == to`. An eviction has no id of its own: the ids it covers are its address.
- A run is contiguous. A set with a gap is two evictions.
- **Evictions nest by containment.** A run that covers older evictions replaces their notes with its own; the same span rewrites a note. Any two spans are nested or disjoint ([[invariants/evictions-nest-or-are-disjoint|evictions-nest-or-are-disjoint]]), so an item that has left stays under the smallest eviction that took it and its stamp never goes stale.
- The context is the *frontier*: every turn no eviction covers and every eviction no later one covers, in id order.
- An eviction renders as one bracketed user-voice message: a fixed sentence naming the span, the note quoted, and the read-back line. Its size depends on the note, not on what it covers.
- The residue stands where its run began and speaks as the user, so the context opens with a user-role item even when a prompt leaves under a note while its answers stay.

## Who may edit

- **The model** evicts any run of items that cuts no eviction and excludes the turn being written, its own live prompt included, with a required one-line note of at most 240 bytes.
- **The harness** forces one prefix span with no note, and never rewrites a lone eviction, since that saves nothing. A forced eviction may take the live prompt; only the model's note keeps what the prompt asked, which is why the warning comes first.
- **The user** withdraws turns with `/clear` and `/rewind`. A withdrawal leaves no residue, dominates any eviction over the same turns, and anchors at the start of an item. The withdrawn turns stay readable.

## Rejected

- **Summarisation.** Loses what it omits and drifts under repetition; it also costs a provider call when the context is fullest.
- **Codex-style rollover.** Discards the whole history behind a server-side store with opaque item ids and a short handoff note. Here the newer half stays, the record is the session's own file, and addresses are turn ids the model already reads.
- **Recursive language models.** The prompt becomes a variable the model peeks at, searches and slices. `exarch-transcript` has those verbs; the context is still sent as real messages, so the cache and tool pairing hold.
- **A compactor tree over the history** (one bounded summary per node, merged by age). Span addressing and nesting are taken from it; the compactor model, the age-driven merging and history sent as text are not.
- **Per-message eviction.** Cuts a tool call from its result.
- **The exchange as the atom.** A prompt followed by two hundred tool turns is one unweighable exchange; the request overflows, and the next prompt sheds the whole task.
- **A set of turns with a marker per gap.** The marker is re-derived at render time, has no address the model can evict, and grows with what departed.
- **A forced eviction that steps over the live prompt**, cutting two spans around it. The planner and the fold would have to know what a prompt is; keeping what was asked is the model's note's job.

## See also

[[internals/context-fold|context-fold]] (the table, the cut planner and the gauge),
[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]],
[[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]],
[[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]],
[[internals/session-record|session-record]],
[[decisions/260814_one-seam-one-log|one-seam-one-log]],
[[design/agents|agents]],
[[map/exarch/builtins|builtins]].
