# The model's context is a fold of the record

**The model's context is a pure function of the session record: turns are its atom, a gist in the model's own words stands for one unbroken stretch of them and can be opened again, and the context changes only when it must be sent anew.**

## Context and record

- The *record* is everything the lineage recorded; it is never rewritten. The *context* is what the next request carries; `exarch-context` shortens it and looks under it.
- Nothing stores the context. Replaying the record yields the context the live session had.
- **The system prompt holds what is true of the run, a message what was true at a moment.** The time an agent began is said once, in a message ahead of every turn, and the time of a resume in its note. So a resume finds the prompt it recorded, unless the build, the instructions or the grant have changed, and the provider's cache and the model's thoughts survive it.
- A turn under a gist is not deleted. Its records stay where they were written, and the context keeps their address.

## The turn is the atom

- A *user turn* is a prompt or a resume's note. An *assistant turn* is the assistant message, the tool results it called for, and whatever is said before the next request.
- Every tool call is answered at a turn boundary. A cut inside a turn would strand a call or its result, so no gist ends inside one.
- The context is weighed at every turn boundary, not once per prompt. An agentic run is one prompt followed by hundreds of turns; weighed per prompt, the work in hand could be neither shortened nor afforded.
- The turn being written is refused to every gist and read ([[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]]).
- Turns take ids from one sequence minted by the log, monotone down the lineage: a rewind never reuses an id and a child's first id lies above its parent's. Every tool result ends with `TURN: N`, so the model addresses the past without a listing.

## A picture is a row of its turn

- `exarch-look` records the file itself, in base64, as a row of the turn whose call looked. There is no file to go missing, no digest, and no state between kept and named: a resume, and a reader on another machine, send the bytes the live session sent.
- It goes where its turn goes. A rewind withdraws it, a gist hides it at the next fold, a helper born with `mnemon` inherits it with the turn (so only one started in a later turn), and an `amnemon` one never does.
- It is sent in one message of the user's voice, after the last answer of the batch, since nothing may stand between the answers to a reply's calls.
- What is sent is a function of the record and the model: a model that cannot see is sent a line in the picture's place, and the picture again once another is chosen. The catalog says who sees, and `ModelSelection` keeps its answer for as long as the choice.
- A picture is weighed at what the largest costs a model, whatever its file holds. A request that is too heavy in bytes is relieved as an overflow is, copying lines even where the tokens are few. The newest turn is never copied, so a turn may look at four pictures and no more (`MOST_IN_A_TURN`).

## A gist stands for a stretch

- A *gist* is a short text in the model's own words that stands for the turns `[from, to]`, both ends inclusive. It has no other name than its stretch.
- **Gists nest.** Any two stretches are nested or disjoint ([[invariants/gists-nest-or-are-disjoint|gists-nest-or-are-disjoint]]), so old work is a tree without anything having to hold one. There is no limit on how deep it goes: an agent that lets one gist grow turn by turn adds a level each time.
- **A gist opens into 1 to 20 things.** Opening goes one level at a time, so each step costs a page, and four levels reach over 100,000 turns. Over a longer stretch the model gives gists for its parts in the same list.
- A list is taken whole or not at all, and its order means nothing.
- The same stretch given again replaces the words.
- **A gist says when its turns ran**, from the first record of the earliest to the last record of the latest, so a gist of gists covers all that it replaces. exarch reads the times off the record and never asks the model, which would invent them. They are absolute and in UTC, so that a resume, on whatever machine, sends the same words. A row of `list` or `open` says them too, as do a person's `/context` and the call's own line.
- A gist reaches the model as a user message that quotes it on one line and calls it a record, not a request: it is the model's words, and may carry a file's ([[invariants/only-exarchs-own-words-take-the-system-voice|only-exarchs-own-words-take-the-system-voice]]).
- A gist is no evidence. What it omits is still there to be read, which is what tells it from a summary.

## The context changes only at a fold

- The provider caches the longest unchanged prefix of a request, and a Claude refuses its thoughts behind a changed one ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]). An edit at turn *k* therefore rewrites everything from *k* on.
- So a gist *waits*: it is recorded and can be opened at once, but the context goes on showing what it covers. At a *fold* all waiting gists take their places together ([[invariants/the-context-changes-only-at-a-fold|the-context-changes-only-at-a-fold]]). A model can write its gists ahead, as a piece of work is finished, at the price of the words.
- The model chooses the stretches and the words, because only it knows what the turns were for. exarch says when, and checks facts.
- Where the model gives none in time, exarch copies opening lines out of the oldest turns, says that they are copied, and never speaks in the model's voice. The newest turn is never among them.

## A rewind undoes

- `/rewind` takes a turn and all after it out of the conversation, `/clear` all of them. For the agent they are gone: no verb lists, reads or finds them, and an id that isn't there gets one answer whatever the reason. The record keeps them for people.
- A gist is an act of the turn it was given in, so a rewind also takes back the words given in the turns it removes, unless the context has already shown them.
- A rewind into a shown gist is refused, since the turns under it no longer stand in the context one by one.
- A child has its actor's turns and gists under the actor's ids, and a later rewind of the actor is not its own ([[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]]).

## Rejected

- **A summary by a second model, or by the provider.** It loses what it omits and drifts under repetition, and costs a request when the context is fullest. A gist over gists can drift too; opening is the remedy.
- **Editing in passing.** A cut that takes effect at once rewrites everything after it, and costs a Claude its thoughts, for each small saving.
- **Unfolding in place.** What is opened stands at the end, like any command's output; put back where it was, it would change the prefix.
- **Keeping the provider's cache by requests that ask for nothing.** An entry that lives an hour covers a rest and a long command, and needs no timer. What exarch asks for at rest is gists, which shorten the next request; the agent can then only read its own turns and give them ([[invariants/an-exchange-nobody-asked-for-has-no-powers|no powers]]).
- **Codex-style rollover.** Discards the whole history behind a server-side store with opaque item ids and a short handoff note.
- **Recursive language models.** The prompt becomes a variable the model peeks at, searches and slices. `exarch-context` has those verbs; the context is still sent as real messages, so the cache and tool pairing hold.
- **A compactor tree over the history**, merged by age. No theme decides its nodes.
- **A gist over part of a turn, or over a set with a gap.** The first cuts a tool call from its result; the second has no address.

## See also

[[internals/context-fold|context-fold]] (the tree, the copied lines and the gauge),
[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]],
[[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]],
[[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]],
[[internals/session-record|session-record]],
[[decisions/260814_one-log|one-log]],
[[design/agents|agents]],
[[map/exarch/builtins|builtins]].
