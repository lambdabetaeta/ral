# The transcript is an information graphic

**The transcript is an information graphic: a block's kind is its shape, its agent its hue, its magnitude its lightness, size or grain; a card is an open document over a closed set of marks; an act is a barrier that renders alone.**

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
| block kind | shape | one rail glyph per kind, no two kinds sharing one |
| producing agent | hue | rail, matrix row, pin frame; six hues descending in lightness so they separate under deuteranopia and protanopia |
| magnitude (lines changed, tokens) | lightness | rail value step, the ctx% bar, the elapsed-wait bar |
| magnitude | size | log2 bars on collapsed headers; one sparkline bar per call |
| addition/deletion ratio | grain | a braille run on a diff header |
| unreliability of prose | saturation, background | context pressure drains foreground saturation; an echo of the script just run washes the background; neither touches lightness |

- **The rail is the keystone.** The left two columns of every block carry shape, hue and lightness at once, so the session's shape reads as a thumbnail. The human's prompt is the one block not tinted by an agent's hue.
- **Position separates events from state.** The rail on the left is what happened; the pin register on the right edge is what is ([[design/pins|pins]]). The agents-by-turns matrix re-projects the same blocks: row hue is the agent, brightness is token spend relative to the heaviest spender.
- **Detail is dialled, not toggled.** A dialable part reads at `Tally` (the numbers), `Summary` (the representative slice) or `Full`, and opens at `Summary`. A run's effects and a diff dial down to `Tally`; a deliberation and an act floor at `Summary`. No block reduces to its glyph, and prose, being the answer rather than process, is never reduced.
- **A run of observations is one block.** Reads, greps and execs are recoverable context and coalesce under the call that made them; a run of file changes and an act are barriers that end the run and draw whole.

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
- An unrecognised mark or role degrades to plain text instead of dropping the card, because a card is a deliberate act of the model.
- The card's mark tree is the fact in the record; the TUI and headless printers each style the same tree.
- A card is not the only source of presentation. Core reports observations that carry no mark, and exarch alone composes cards from them ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]). A file write or edit is not a card but one `Change` with its diff cut at the source ([[decisions/261006_a-file-change-is-one-fact|a-file-change-is-one-fact]]).
- The model is taught the marks in its system prompt; the files are in [[map/exarch/cards|cards]].

## Acts: a barrier that renders alone

**An act changes the world outside the turn; an observation reads it.** An observation is recoverable by asking again; an act is not. The fleet's and the clock's audit trail is the acts, as the diff is the filesystem's.

- An act renders as its own block, in arrival order, and is never folded into a neighbouring run of reads.
- Acts are enquiry verbs: `spawn`, `stop`, `dismiss`, `message`, `reply`, `schedule`, `unschedule`, `gist` and `look`. Looking under a gist is an observation and draws no row.
- Two shapes tell acts apart by when the effect lands: `↗` for a fleet act, which lands at once; `◷` for a time act, on a clock. `↘`, a subagent landing, is the inbound twin of `↗`. A refused act of either kind wears `╳`, the error mark.
- **An act carries no magnitude.** Its consequence is not proportional to its argument: a four-word `message` can redirect an agent, while a long prompt may spawn one that does nothing. Its rail sits at the unlightened agent hue, which is the reading "no quantity here" should have.
- One row reads `verb [subject] payload`. The verb column is pinned, because the verb vocabulary is closed and aligns down the page; the subject is a free name, so it is bracketed rather than given a column. A `reply` payload is ral source, coloured as ral. A `look` is the exception: `look [shape]`, or `look [refused: why]`, then the whole path on a row of its own, since a path is too long for a column.
- **An act is drawn when the enquiry handler attempts it on its target.** A refusal there, such as `stop` on a non-descendant, is the same row under `╳` with a `refused:` payload in the error tier. A file `look` cannot read is refused there too. A refusal before the attempt (a spawn guard, a grant check, a payload decode, a `reply` from an agent that does not return) raises to the model and draws no row: nothing outside the turn moved, and a row would assert an event the world never saw.
- The model's copy of a refusal is the raise; the row is the user's.

## Rejected

- **A Gantt ribbon of phase durations in the status line:** per-phase duration barely varies across turns, so the variable carried nothing and its lightness ramp saturated at the baseline.
- **A per-block rail-only level:** a block never reduces to its glyph.
- **A waver for low-confidence prose:** value oscillation reads as a render glitch and spends the lightness that means magnitude.
- **Magnitude in hue, or in motion:** hue is unordered; motion cannot persist.
- **A magnitude for acts** from payload length: ranking would be a lie on the ordered channel.
- **An act left in a run of reads with its bar suppressed:** it is misfiled, not merely mis-decorated.
- **Three pinned columns for an act row:** pinning a free-name column pads every row to the longest name nobody used.
- **A row for a refused spawn:** it records a non-event.
- **A separate dashboard pane:** it duplicates the data; the transcript is the graphic.
- **Concrete styles from a kit** instead of roles: a kit could bind magnitude to hue, and the palette would scatter across kit code.
- **Typed card kinds beside one generic card:** two code paths and the typed-versus-generic split stay.
- **A card taxonomy decoded in core:** core would carry presentation ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]).

## See also

[[map/exarch/cards|cards]], [[map/exarch/tui|tui]], [[design/pins|pins]], [[design/endings|endings]].
