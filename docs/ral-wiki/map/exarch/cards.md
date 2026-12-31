---
generated_at_commit: 15bf21b56
generated_at_date: 2026-12-30
covers_paths: [exarch/src/card.rs, exarch/src/card/]
---

# Map: exarch / cards

A card is a closed set of marks decoded once and drawn by one interpreter; this page names the model, renderer and block files. The argument is in [[design/transcript-graphic|transcript-graphic]]; the model's own vocabulary for marks is `exarch/data/surface.md`.

## The model and its ral form (`exarch/src/card/`)

- `card.rs` — `Card(Vec<Mark>)`, `Mark` (`Text`, `Measure`, `Fields`, `Diff`, `Raw`), the closed nominal `Role`, `Span`, `Measure` and its magnitude-only `Readout`, `FileDiff`, `RawBytes`, `Card::has_diff`, `Card::magnitude`, `summary_line` (the one-line digest the pin nudge reads). Its module doc states the level-of-measurement rule. `#[derive(Datum)]` on these declarations, and on those of `diff.rs`, is how a card reads and writes as a ral value: a field that is missing, unknown or of the wrong shape is refused by name, and a role is a tag, plain ink `` `plain ``.
- `codec.rs` — what no declaration says: `Card::read` (a `` `card `` of marks, or one mark alone, is a card), a `Measure`'s label and a `FileDiff`'s path standing beside their numbers, the bytes of `raw`, a written diff counting no fewer changes than it shows (a count may be left out), and the words for text where a number belongs. `HostSurface` is what the host's editors and `skill` surface, `printed_card` the card of a value of no class, and `fault` what is wrong with a value that claims to be a card, which `exarch-surface` refuses. A pin reads back through the same declarations ([[invariants/a-pin-reads-back-as-it-renders|a-pin-reads-back-as-it-renders]]).
- `diff.rs` — `Diff`, `Hunk`, `Row`, `Tag`, `Seg`; `Diff::between` is the one place two texts become hunks, cut at the source.
- `change.rs` — `Change { path, outcome, diff }`, `Change::of` (a write observation to its change), `change_card`, `settled`.
- `observation.rs` — `DrawnObservation::of`, the one refinement of a core observation to what the host draws; `observation_card` for an effect, and the `Listing`s that group a burst's reads, greps and execs. Core's observation carries no mark ([[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]).
- `session.rs` — `session_card`, which opens a view of an exarchate.
- `resources.rs` — `ProbeRow`, `Policy`, `rows_mark`: the host-composed `/resources` card.
- `testkit.rs` — test constructors.

## Producers and consumers

- Enters through `row` in `exarch/src/shell_eval/surface.rs`, which turns each `Surfaced` into an observation, a change, a skill, a notice, a card or a done ([[map/exarch/shell-eval|shell-eval]]), and through the agent's pin register, `exarch/src/agent/enquiry/pins.rs` ([[design/pins|pins]]).
- Joined into blocks by the view fold: `BlockKind::Card`, `BlockKind::Changes`, `Blocks::change`, `Blocks::observe` in `exarch/src/record/view.rs`.
- Drawn by `render_card_framed`, `render_card_unframed` and `render_register` in `exarch/src/tui/line.rs`, inked by `span_style` in `exarch/src/tui/palette.rs` ([[map/exarch/tui|tui]]); by `card_stderr` in `exarch/src/headless.rs`; and by `desktop/ui/js/card-renderer.js` ([[map/exarch/frontend|frontend]]).

## See also

[[design/transcript-graphic|transcript-graphic]], [[design/pins|pins]], [[map/exarch|exarch]].
