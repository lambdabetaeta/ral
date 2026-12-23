# A pin is state in a keyed slot

**A pin is agent-owned state in a keyed slot, overwritten rather than appended, and read back only as the canonical card it renders, so what is stored and what is shown cannot drift.**

## Canonical read-back

- A slot holds a decoded card. `` exarch-pins `read `` returns that card re-encoded in its one tagged spelling, never the value the author wrote: sugar the decoder accepts (a bare-string span, a bare mark) comes back tagged, and an unknown mark comes back as the plain text it degraded to ([[invariants/a-pin-reads-back-as-it-renders|a-pin-reads-back-as-it-renders]]).
- **Only what the card renders can be read back.** An authored value could otherwise carry state the decoder discards, and the register would hold a truth the screen does not show. Two states that render identically are one state to `` `read ``.
- A kit that owns a key treats its card as a serialization: read it back, destructure it against its own schema, change it, `` `set `` it again. There is no second copy to keep in step.
- Read-after-write holds inside one run: the handler writes the pin's line, which folds into the register, before it returns, and a following `` `read `` or `` `list `` reads that same register.

## Events append, state overwrites

| kind | example | lives in | overwritten | in the record |
|---|---|---|---|---|
| event | a tool call, prose, a diff, an effect | scrollback | no | yes |
| host-authored state | the agent matrix, the ctx% gauge | chrome, redrawn each frame | yes | no |
| model-authored state | a task rollup, a build's status, the file under edit | the pin register | yes | yes: the register is its fold |

- A model that holds a changing datum has two moves in the transcript: stream a new card per change, or show nothing. Streaming marches `tasks 0/3`, `tasks 1/3`, … down the scrollback, so the reader compares marks by their position in time. A pin holds the datum at one fixed position of the graphic ([[design/transcript-graphic|transcript-graphic]]) and updates it in place.
- A register is the model-authored counterpart of the matrix: the same graphic grammar (marks at fixed positions), authored by the agent instead of the host.
- Identity is the agent's to name. The host cannot infer which cards are the same datum, so the key is model-chosen and none is reserved.

## The surface

`exarch-pins` is a family of four tags, answered by the enquiry handler ([[map/exarch/builtins|builtins]]).

- `` `set [key: Str, body: Card] `` overwrites one slot with an ordinary [[map/exarch/cards|card]]; anything the transcript can show is pinnable with no apparatus.
- `` `clear <key> `` empties a slot, a no-op when it is already empty.
- `` `read <key> `` answers `` `some `` card or `` `none ``.
- `` `list `` answers the occupied keys in key order, as `` `set `` and `` `clear `` do once the slot is written.
- The family is foreground-only: a call inside `spawn { … }` is an error. The register belongs to one agent, so a read-mutate-set cannot lose an update to another thread, and a sub-agent's register is its own.
- Tasks and goals are not host concepts. `exarch-tasks` and `exarch-goal` are agent prelude over this one family. Every task mutator reads the `tasks` pin, decodes it against the kit's row shape, and writes the new rollup through one write point that clears the slot only when the list is empty. A card under `tasks` the kit's decoder does not recognise fails the next kit call with an error naming the expected shape.

## Lifetime and placement

- **The register is a fold of the run's log**, as mail and schedules are ([[internals/session-record|session-record]]). A pin's line carries its whole card, or none to empty the slot; the agent, the nudge and the TUI read the one register, and nobody keeps a second.
- So a pin outlives exchanges, an engine and a restart: a resumed agent has the list it was working from, and its opening note names the keys. `/clear` and the agent's end empty the register. An agent starts with none, a `/branch` too, since a pin says what its own agent is doing.
- The TUI draws the register as a flat column on the right edge of the focused agent's tab, in that agent's hue and in the order of the keys, never as an overlay over scrollback. It takes only the margin the reading cap leaves free, so the transcript never narrows. Below a minimum margin the register is omitted; no reduced form replaces it.
- Headless draws nothing for a pin; `` `read `` and `` `list `` answer the same.
- The nudge tells the model when its pinned state changes: once per change of the register's digest ([[internals/agent-lifecycle|agent-lifecycle]]).

## Rejected

- **A single status line:** one slot cannot hold concurrent pins, and it special-cases a place instead of giving a primitive.
- **The key alone in the record, the card in memory:** a resume brought back the conversation without the task list the model was working from.
- **The host coalescing same-shaped cards into one slot:** identity is the kit's to name, and structural coalescing would change scrollback under kits that meant to append.
- **Tasks as extra matrix rows:** the matrix is host-authored process state with the session's lifetime; tasks are model-authored intent with the kit's.
- **A disposition field on the card:** it would touch every card and the decoder; a pin wraps an unchanged card.
- **Pins that carry a datum and a typed handle that renders it:** state and view agree statically, but every pin needs a handle, so pinning a stray fact acquires ceremony. Canonical read-back removes the drift by identity.
- **Verbatim read-back beside the decoded card:** the register could hold state the screen does not show.
- **A state slot written beside the card:** nothing relates a card to a state it misdescribes.
- **Task state as host builtins:** atomic mutation is already given by per-agent residency, and Rust would serve exactly one kit.

## See also

[[design/transcript-graphic|transcript-graphic]], [[map/exarch/cards|cards]], [[map/exarch/builtins|builtins]], [[map/exarch/tui|tui]].
