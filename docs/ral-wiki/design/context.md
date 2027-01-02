# The model's context is a fold of the record

**The model's context is a pure function of the session record: turns are its atom, a gist in the model's own words stands for one unbroken stretch of them and can be opened again, and the context changes only where that at least halves what follows, or when it must be sent anew.**

## Context and record

- The *record* is everything the lineage recorded; it is never rewritten. The *context* is what the next request carries; `exarch-context` shortens it and looks under it.
- Nothing stores the context. Replaying the record yields the context the live session had.
- **The system prompt holds what is true of the exarchate, a message what was true at a moment.** The time an agent began is said once, in a message ahead of every turn, and the time of a resume in its note. So a resume finds the prompt it recorded, unless the build, the instructions or the grant have changed, and the provider's cache and the model's thoughts survive it.
- A turn under a gist is not deleted. Its records stay where they were written, and the context keeps their address.

## The turn is the atom

- A *user turn* is a prompt or a resume's note. An *assistant turn* is the assistant message, the tool results it called for, and whatever is said before the next request.
- Every tool call is answered at a turn boundary. A cut inside a turn would strand a call or its result, so no gist ends inside one.
- The context is weighed at every turn boundary, not once per prompt. An agentic run is one prompt followed by hundreds of turns; weighed per prompt, the work in hand could be neither shortened nor afforded.
- The turn being written is refused to every gist and read ([[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]]).
- Turns take ids from one sequence minted by the log, rising: a rewind never reuses an id, and the first id of a `mnemon` helper lies above its parent's, while an `amnemon` helper, a listener and a `/new` begin at 1. The result of every `ral` call that ran ends with `TURN: N`, so the model addresses the past without a listing.

## A picture is a row of its turn

- A picture enters a turn in two ways, each as a transcript row of its own that moves no state. `exarch-look` records the file itself, in base64, with its path, while its call runs (`Looked`). A picture that came with a person's message follows the row of its message, and is admitted wherever a steering line may stand (`Attached`). The path belongs to the row and not to the `Picture`, so a message cannot bring one. There is no file to go missing, no digest, and no state between kept and named: a resume, and a reader on another machine, send the bytes the live session sent.
- It goes where its turn goes. A rewind withdraws it, a gist hides it once it is shown, a helper born with `mnemon` inherits it with the turn (so only one started in a later turn), and an `amnemon` one never does.
- It is sent as a message of the user's voice. One looked at goes after the last answer of the batch, since nothing may stand between the answers to a reply's calls.
- What is sent is a function of the record and the model: a model that cannot see is sent a line in the picture's place, and the picture again once another is chosen. So it is too for one that came with a message, if the model is changed later. The catalog says who sees, and `ModelSelection` keeps its answer for as long as the choice.
- A picture is weighed at what the largest costs a model, whatever its file holds. A request that is too heavy in bytes is relieved as an overflow is, copying lines even where the tokens are few. The newest turn is never copied, so a turn may look at four pictures and no more (`MOST_IN_A_TURN`).

## A message is words and pictures

- What a person says is a `UserMessage`, words and pictures, in either box and wherever it goes or comes back. Where only words are shown, its pictures are counted.
- **One function makes a picture fit** (`Picture::fitted`): laid on white, at most 3000 pixels a side and never enlarged, a PNG, or a JPEG shrunk until it fits where that is too heavy. A picture has at most 1 MiB with a message and 2 MiB looked at.
- **Untrusted bytes are bounded before they are decoded, and written anew.** The page does not read a pasted file of more than 64 MiB, and one of more than 40 million pixels is refused by its header. What the terminal reads from the clipboard `arboard` has decoded, within the 512 MiB that `image` allows. A picture is prepared once, off the thread that draws, and what was prepared is what is sent. Nothing of the file goes on but its pixels, so also not where a photograph was taken.
- **A picture costs the log its bytes twice:** in the queued message and in the turn, as words do, and nowhere else: not in errors, notes, live updates or previews. That is at most 1 MiB, or 1.4 MB in base64, each time: 2.8 MB for a picture, and about 11 MB for a message of four. A message still queued at a crash is written once more, by the opening that hands it on, instead of the turn.
- **At most four wait for an agent.** The newest turn is sent whole and Gemini takes 20 MB; four looked at and four with a steering line are 16.8 MB in base64. A fifth is refused, and so is any picture for a model that does not see, judged by the model in force. If the model changes before the message is read, its picture is a line, as above.
- A message with pictures is a prompt of its own: joined to its neighbours, nobody could say which picture went with which words.
- A message may have pictures and no words. No empty text is sent for it, and where a person would read none, it is "(a picture)".
- **Pasting gives the agent no authority.** It names no path, changes no grant and gives the agent no file. The page has no command that reads the clipboard; in the terminal only a key reads it.

## A gist stands for a stretch

- A *gist* is a short text in the model's own words that stands for the turns `[from, to]`, both ends inclusive. It has no other name than its stretch.
- **Gists nest.** Any two stretches are nested or disjoint ([[invariants/gists-nest-or-are-disjoint|gists-nest-or-are-disjoint]]), so old work is a tree without anything having to hold one. There is no limit on how deep it goes: an agent that lets one gist grow turn by turn adds a level each time.
- **A gist opens into 1 to 20 things.** Opening goes one level at a time, so each step costs a page, and four levels reach over 100,000 turns. Over a longer stretch the model gives gists for its parts in the same list.
- A list is taken whole or not at all, and its order means nothing.
- The same stretch given again replaces the words.
- **One size for every text: aim at 2,000 bytes, refused over 4,000.** A gist stands for up to 20 turns or gists, a squeeze of up to 20 to 1 at each level, so one size must hold what matters of the largest. Only the outermost are sent, and 30 of them at 2,000 bytes are some 15K tokens, well within the target of 50K.
- **A gist says when its turns ran**, from the first record of the earliest to the last record of the latest, so a gist of gists covers all that it replaces. exarch reads the times off the record and never asks the model, which would invent them. They are absolute and in UTC, so that a resume, on whatever machine, sends the same words. A row of `list` or `open` says them too, as do a person's `/context` and the call's own line.
- A gist reaches the model as a user message that quotes it on one line and calls it a record, not a request: it is the model's words, and may carry a file's ([[invariants/only-exarchs-own-words-take-the-system-voice|only-exarchs-own-words-take-the-system-voice]]).
- A gist is no evidence. What it omits is still there to be read, which is what tells it from a summary.

## The context changes only at a fold

- The provider caches the longest unchanged prefix of a request, and a Claude refuses its thoughts behind a changed one ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]). An edit at turn *k* therefore rewrites everything from *k* on.
- So a gist *waits*: it is recorded and can be opened at once, but the context goes on showing what it covers. A *fold* from a turn shows those that begin there or later, all together ([[invariants/the-context-changes-only-at-a-fold|the-context-changes-only-at-a-fold]]). A model can write its gists ahead, as a piece of work is finished, at the price of the words.
- **exarch folds from the oldest outermost waiting gist from which on that at least halves what stands.** The newest turn counts on neither side, for no request has carried it; nor do thoughts, for a Claude loses them by a fold, which is no reason to make one, and not every maker is sent them all. So a long call gisted in the very next one is gone from the request after it, and a small gist far back waits. Where the whole context must be sent anew, everything that waits is shown.
- **Why half.** A fold writes again what it leaves behind its place, at the price of a write *w* and not of a cached read *r*, and saves *r* on what it takes, at every later request. If it takes at least as much as it leaves, it is paid for within *w/r − 1* requests: 24 where a read costs a twentieth and a write a quarter more than plain input, 3 where a read costs a quarter and a write nothing extra. A rule that knew the prices would gain under a hundredth.
- A long context costs at every request, however large the window. So an agent is asked for gists past 200K tokens, or past half of a window that is smaller.
- The model chooses the stretches and the words, because only it knows what the turns were for. exarch says when, and checks facts.
- Where the model gives none in time, exarch copies opening lines out of the oldest turns, says that they are copied, and never speaks in the model's voice. The newest turn is never among them.

## A rewind undoes

- `/rewind` takes a turn and all after it out of the conversation, `/clear` all of them. For the agent they are gone: no verb lists, reads or finds them, and an id that isn't there gets one answer whatever the reason. The record keeps them for people.
- A gist is an act of the turn it was given in, so a rewind also takes back the words given in the turns it removes, unless the context has already shown them.
- A rewind into a shown gist is refused, since the turns under it no longer stand in the context one by one.
- A child has its actor's turns and gists under the actor's ids, and a later rewind of the actor is not its own ([[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]]).

## Rejected

- **A summary by a second model, or by the provider.** It loses what it omits and drifts under repetition, and costs a request when the context is fullest. A gist over gists can drift too; opening is the remedy.
- **A cut wherever it lies, as soon as it is given.** It rewrites all that stands behind it, and costs a Claude the thoughts there, for however small a saving.
- **Unfolding in place.** What is opened stands at the end, like any command's output; put back where it was, it would change the prefix.
- **Keeping the provider's cache by requests that ask for nothing.** An entry that lives an hour covers an agent's time quiesced (its work finished or stopped) and a long command, and needs no timer. What exarch asks of a quiesced agent is gists, which shorten the next request; the agent can then only read its own turns and give them ([[invariants/an-exchange-nobody-asked-for-has-no-powers|no powers]]).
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
[[design/agents|agents]],
[[map/exarch/builtins|builtins]].
