# The transcript is an information graphic

**The transcript is an information graphic: a block's kind is its shape, its agent its hue, its magnitude its lightness, size or grain; a card is an open document over a closed set of marks; an event is one line of one shape.**

The model is Bertin's *Sémiologie graphique*: a graphic is an encoding, and each visual variable carries one datum.

## The discipline

Variables differ in what they can say.

- **Rankable** variables say "more": size (Bertin's one strictly quantitative variable), value (lightness) and grain. They carry magnitude.
- **Tell-apart** variables say "different": hue and shape. They carry identity.
- **A datum goes on a variable of its level of measurement, and the two classes never swap**: hue cannot rank, so a heat ramp in hue reads by convention only, and it would collide with hue's job of naming the agent. A kit names a role, never a colour, so it cannot put a quantity on hue.
- An unbounded magnitude is drawn log-scaled, so it reads as a rank; a bounded one is proportional to its bound. The digits stay the source of exact numbers.
- A variable that does not vary carries no information, so constant ink is not drawn.

| datum | variable | encoded in |
|---|---|---|
| block kind, or an event's sign | shape | one rail glyph each, no two sharing one |
| producing agent | hue | rail, matrix row, pin frame; six hues descending in lightness so they separate under deuteranopia and protanopia |
| magnitude (lines changed, tokens) | lightness | rail value step, the ctx% bar, the elapsed-wait bar |
| magnitude | size | log2 bars on collapsed headers; one sparkline bar for each of the last thirty calls |
| addition/deletion ratio | grain | a braille run on a diff header |
| deliberation | saturation, lightness | thinking prose is drained and dimmed; an answer is drawn at full ink |

- **The rail is the keystone.** The left two columns of every block carry shape, hue and lightness at once, so the session's shape reads as a thumbnail. The human's prompt is the one block not tinted by an agent's hue.
- **Position separates events from state.** The rail on the left is what happened; the pin register on the right edge is what is ([[design/pins|pins]]). The agents-by-turns matrix re-projects the same blocks: row hue is the agent, brightness is token spend relative to the heaviest spender.
- **Detail is dialled, not toggled.** A dialable part reads at `Tally` (the numbers), `Summary` (the representative slice) or `Full`, and opens at `Summary`. A run's effects and a diff dial down to `Tally`; a deliberation and an event with a text beneath floor at `Summary`. No block reduces to its glyph, and prose, being the answer rather than process, is never reduced.
- **An answer is read as thought and then prose.** However the model interleaved them, its thoughts join the deliberation before them as one stretch, and its prose is one block after it.
- **A run of observations is one block.** Reads, greps and execs are recoverable context and coalesce under the call that made them; a run of file changes and an event are barriers that end the run.

## Cards: open documents over closed marks

**A card is an ordered stack of marks a kit composes in ral; the set of cards is open and the set of marks is closed.**

- The kit declares *data and its level of measurement*, never appearance. Exarch owns the one binding from level to variable, so the encoding is correct by construction.
- Five marks:
  - `text`: nominal. A span may name a role (`path`, `code`, `ok`, `warn`, `bad`, `muted`, `strong`), which maps to hue and never to magnitude.
  - `measure`: ordered. Bounded, it is a proportional bar; unbounded, a log2 size bar.
  - `fields`: an aligned `(label, value)` matrix in one label column; the columns belong to the card, so several `fields` marks align as one table.
  - `diff`: the densest mark, binding size, grain, value (rail lightness) and shape (`▎`).
  - `raw`: un-encoded bytes, honest about being an image.
- Composition is one rule at three scales: a card stacks marks, `fields` nests marks in its values, `text` nests roles in its spans.
- **Open cards over closed marks is the only split that is extensible and total.** A closed set of cards needs a decoder and a renderer per kind; an open set of marks would leave the renderer partial. With five marks one decoder and one interpreter are total, and width reflow, disclosure and the structured log keep working.
- A card with an unrecognised mark or role is shown as its plain value instead of being dropped, because a card is a deliberate act of the model.
- The card's mark tree is the fact in the record; the TUI and headless printers each style the same tree.
- A card is not the only source of presentation. Core reports observations that carry no mark, and exarch alone composes cards from them ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]). A file write or edit is not a card but one `Change` with its diff cut at the source. The diff is taken where both texts already stand, in the edit builtin or from core's write snapshots, so the record carries hunks and never the bytes.
- The model is taught the marks in its system prompt; the files are in [[map/exarch/cards|cards]].

## Events: one line of one shape

**Every event reads `mark verb [brackets] words`, with anything long on the rows beneath.** Answers, thoughts, scripts, diffs, cards and the effects of a call are not events.

- The mark says who moved: `↗` the agent does something beyond its own script, `↘` something comes back to it, `▪` exarch says something, `╳` something failed, was refused or was cancelled. Its colour says only that last.
- The brackets hold the name where there is one, and what came of it where there is none: a `look` has no name, and its path, too long for the line, stands beneath.
- Beneath stand what was said (a `spawn`, a `post`, a `reply`), what arrives (a post or a wakeup, without the header the model reads), a path, or the fields of a provider failure. A remedy, where there is one, is worded by each reader.
- **What a listener hears is drawn for a person** (`Event`, `exarch/src/record/event.rs`): the fields of an event's `data` are a `fields` mark, a string as itself and anything else as ral prints a value; the envelope is left out, a listener hearing one event type. An event without such fields, or one that cannot be read, is the line it came as. The words are a stranger's: a value's later lines stay in its column, a label is one short line, and a character that would move the cursor or reorder the text is blanked. The model and the log have the JSON as it came.
- **An event is computed from its record on reading, and never stored.** What a reader does it decides from the record, never from an event, and no text for the model is made from one.
- **An event carries no magnitude**, since a length of text would rank nothing: a four-word `post` can redirect an agent, while a long prompt may spawn one that does nothing, so its rail sits at the unlightened agent hue.
- Consecutive events stand together, with no blank row between them; a blank row parts them from a script above or below.

An *act* changes the world outside the turn, where an observation only reads it; each enquiry verb is one, and loading a skill is not. **An act that the enquiry handler attempts is an event, done or refused**: a refusal keeps its verb, under `╳`, with `refused:` and the reason. The model's copy of a refusal is the raise. What fails before the attempt, such as an argument that does not decode, raises to the model alone.

## Rejected

- **A Gantt ribbon of phase durations in the status line:** per-phase duration barely varies across turns, so the variable carried nothing and its lightness ramp saturated at the baseline.
- **A per-block rail-only level:** a block never reduces to its glyph.
- **A waver for low-confidence prose:** value oscillation reads as a render glitch and spends the lightness that means magnitude.
- **Magnitude in hue, or in motion:** hue is unordered; motion cannot persist.
- **A column for the verb, or for the name:** pinning a free name pads every line to the longest name nobody used.
- **A separate dashboard pane:** it duplicates the data; the transcript is the graphic.
- **Concrete styles from a kit** instead of roles: a kit could bind magnitude to hue, and the palette would scatter across kit code.
- **Typed card kinds beside one generic card:** two code paths and the typed-versus-generic split stay.
- **A card taxonomy decoded in core:** core would carry presentation ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]).

## See also

[[map/exarch/cards|cards]], [[map/exarch/tui|tui]], [[design/pins|pins]], [[design/endings|endings]].
