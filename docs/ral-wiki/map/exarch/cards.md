---
generated_at_commit: ac492f4f
generated_at_date: 2026-12-01
covers_paths: [exarch/src/record/fault.rs, exarch/src/card.rs, exarch/src/card/diff.rs, exarch/src/card/change.rs, exarch/src/card/value.rs, exarch/src/card/decode.rs, exarch/src/card/encode.rs, exarch/src/card/observation.rs, exarch/src/card/done.rs, exarch/src/card/testkit.rs, exarch/src/card/resources.rs, exarch/src/shell_eval.rs, exarch/src/agent/desk.rs, exarch/src/bus/post.rs, exarch/src/headless.rs, exarch/src/tui/line.rs, exarch/src/tui/diff.rs, exarch/src/tui/palette.rs, exarch/src/tui/block.rs, exarch/src/tui/group.rs, exarch/src/tui/rail.rs, exarch/src/record.rs, exarch/src/record/stream.rs, exarch/src/record/view.rs, exarch/src/tui/scrollback.rs, exarch/data/agent.ral]
---

# Map: exarch / cards

The `exarch-surface` builtin carries a **render document** — a `` `card ``, an ordered
stack of Bertin *marks* a kit composes entirely in ral. exarch decodes it once
into a closed Rust model and draws it through one generic interpreter. The *set
of cards* is open (compose marks, zero Rust per card — a build summary, a test matrix, anything); the *set of marks* stays closed and
small, so the renderer is total and width-reflow, click-to-disclose, and patch
aggregation all keep working. This is
the [[decisions/260618_tui-transcript-as-graphic|transcript-as-graphic]]
discipline extended from the frontend's own chrome to the kit's *content*: the
kit declares **data and its level of measurement**, never appearance; exarch
owns the binding to visual variables. See
[[decisions/260619_surface-carries-documents|surface-carries-documents]].

## The marks

A `` `card `` is a `List` of marks rendered top-to-bottom on one scrollback
[[map/exarch/frontend|block]]. Five marks, closed (`exarch/src/card.rs`):

- **`text`** — the qualitative mark: a run of spans. A span carries an optional
  nominal **`Role`** (`path`/`code`/`ok`/`warn`/`bad`/`muted`/`strong`) mapped to
  a hue, never a magnitude. A heading is a `strong` span.
- **`measure`** `[label, value, max?, unit?]` — the quantitative mark, two
  ordered variables (size + value/lightness). Bounded (`max` present) → a
  proportional fill bar; unbounded → a `log2` size bar. In Rust it is a
  **`Readout`** — `value`/`max?`/`unit?`, the magnitude with no name of its own
  — plus the label this position has to supply. `Readout::plain` supplies the
  figures on every surface, retaining units; a percentage bounded by 100 reads
  `42%` or `42% used`, not a fictitious count of `42/100`. A proportional bar
  fills with the same quantity its figure names, with the remainder muted.
- **`fields`** — the matrix mark: an aligned `(label, value)` table in one shared
  label column (Bertin's selective alignment). A value nests a `text` mark or a
  bare `Readout`: the row carries the label, so the nested position *cannot*
  hold a second one, and a `label` written into a nested `` `measure `` is
  dropped on decode like any other unread field. The columns are the *card's*, not the mark's: a card of
  several `fields` marks — `/limits`, one section per account — aligns as one
  table, since a selective alignment that restarts per section selects nothing.
- **`diff`** `[path, hunks, added, removed]` — the dense composite, a file's
  `Diff`: hunks kept, counts of every changed line. It binds four variables
  exarch already computes: size (magnitude bar), grain (add/del texture), value
  (rail lightness), shape (`▎`). The one mark that earns graded disclosure and
  cross-emit aggregation.
- **`raw`** — un-encoded ink: pre-formed bytes appended verbatim, for output
  outside the grammar. Honest about being an image, not an encoding.

Composability is one rule at three scales: the plane stacks marks (`card`),
`fields` nests marks in its value column, `text` nests roles in its spans.

## Decode — `value_to_card`

`value_to_card` (`card/decode.rs`) is the card decoder, reading marks off the
first-order `FOValue` the surface sink carries, as `encode_card` writes them; `decode_surface` ([[map/exarch/shell-eval|shell-eval]]) tries the observation, edit,
and notice shapes first ([[map/exarch/io-surface|io-surface]]), then the card, then `done`. The wire
shape is `Variant{label:"card", payload: List<mark>}`; each mark is
`Variant{label, payload: Map}`. A bare known mark surfaced unwrapped
(`` `diff [...] ``) is lifted into a one-mark card for convenience; any other
top-level value returns `None` and is dropped. Decoding never fails *within* a
recognised card: an unknown mark label or role degrades to plain `text`,
because a card is a deliberate user-facing act, not a sentinel that might be
malformed. The `diff` mark reads a `path`, a `hunks` list — each hunk its
first line before (`old`) and after (`new`) the edit, and a `rows` list of `{tag, text}` records; a missing `hunks`
lifts to empty so a bare diff still renders — and `added`/`removed`, which
`Diff::carrying` raises to at least the changed rows kept, so an absent count
is exactly them. An `edit` carries the same record, read by the same
`decode_diff`. A worker's cards
arrive in its settled batch and decode here unchanged
([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]).

## Encode — `encode_card`

`encode_card` (`card/encode.rs`) is `value_to_card`'s inverse on the
decoder's image: `value_to_card(&encode_card(&card)) == card` for every `Card`
the decoder can produce. It exists because
[[decisions/260803_register-is-read-write|register-is-read-write]]'s
`` exarch-pins `read` `` hands the model back a stored pin as a value it can destructure,
and that value must be **canonical**, not the bytes a kit happened to author:
a bare-string span or a bare mark — sugar the decoder accepts — comes back
through the tagged form (`` `text [spans: […]] ``), and an unknown mark comes
back as the plain text it already degraded to on the way in. Canonical
read-back is what makes storage and display one thing: a kit cannot smuggle
state through a payload the decoder discards, because the only card
`` exarch-pins `read` `` can ever return is the one the rail already showed.

## Host-composed probe rows — `/resources`

The `/resources` card is composed in Rust, not by a kit: `card/resources.rs`
holds `ProbeRow` — one accumulator's name, current size, optional enforced cap,
and a `Policy` (how it is kept bounded, or that it is not) — and `rows_mark`,
which lays a run of rows out as one aligned `fields` mark. The agent assembles
its own rows (`agent/resources.rs`) and the frontend appends the rows it owns
(`tui/resources.rs`), each thread reading only its own figures.

## Host-composed one-liners — `done`, notices

**A worker's completion keeps core's `Done`, not a pre-worded host copy.**
`value_to_done` decodes the `DoneEvent` into id, title, elapsed time and
`Done = Ending<(), ErrorRecord, CancelCause>`. `Display::Done { outcome }`
stores it through `Datum`; `settled_spans` reads `Done::parts` for the head
and optional detail: `returned`, `failed: …`, ``ran `exit 3` ``, the cause's
message (`timed out`), or `panicked: …`. Failures use
the record's `message`, derived from the typed reason.
Only `Ok(())` has role `ok`; the others have role `bad`. A worker is not a
process, so a failure is not worded `exit N`:
`errand #7 (building) finished after 3 mins 12 secs (failed): build failed`.
`settled_text` flattens the same spans for the headless tee and model wake
(`surface_notice`, `bus/post.rs`); the record view also reads `Done`.

Exarch's admission checks `WorkerState::unclaimed`: a present `Running` or
`Ready` row admits both `Display::Done` and the wake; `Stopping`, absence or
a failed probe admits neither. The worker's other surfaced values still
replay. The check is at admission, not a prediction of later claims.
The REPL gates at its next prompt; batch announces none
([[design/endings|endings]]).

A settlement is *announced*, not bounded, so it is no card at all. Exarch's
transcript seats those spans as a chrome line on the rail — `Chrome::Settled`
lifts to the `↘` of `RailKind::Subagent`, since background work landing in
root's scrollback turns after the run that spawned it is the same event as an
agent's answer arriving, whatever produced it — and synod's fold drops
`Display::Done` unnarrated, a worker thread being exarch's own bookkeeping
rather than anything the window's reader has business with.

Core's ready-boundary housekeeping (`ral_core::shell::runtime::Notice`, decoded by
`Notice::from_surface` in `decode_surface`) has no card. A reaped worker and a pruned binding are each something nobody observed
for a long while — housekeeping, not news — so they are recorded as
`Forensic::Reap` and `Forensic::Prune`, written by `shell_eval::surface`'s
`record` — breadcrumbs no fold projects
([[map/core/engine-protocol|engine-protocol]], [[map/exarch/agent|agent]]).

## Render — one interpreter, one binding table

`render_card_unframed(&Card, width, level)` (`tui/line.rs`) walks the marks at
the width the block is shown at: `render_mark` hands that width to every arm, so
a `text` folds to it, a `fields` mark seats its rows in the card's columns, and
a `diff` measures its line-number gutter against it and wraps each body into
what is left. Every such column is one primitive, `Col` (`tui/palette.rs`,
beside the widths it belongs with): a width in display cells, and the padding
that seats a cell flush left (words) or flush right (figures, whose digits must
end level, so the bars beside them start level). A column is *declared*
(`Col::wide`, where the rows arrive one at a time and could only align with
themselves — an act's verb, a picker's labels, the status line's state slot) or
*measured* (`Col::of`/`seeing`, where they arrive together — field labels,
measure readouts, a diff's line numbers, the fleet matrix's four); the two
differ in provenance alone, and no gutter in the TUI pads by hand. Pure
indentation — the rail margin, a card's inset — is not a column: it holds
nothing. `Cols::of(marks)` measures a card's label and readout columns once,
over every row of every mark, exhaustively; a legend or a fault readout,
standing alone, measures its own. A card is never laid out at a fixed budget and wrapped a second time.
`role_style(Role)`
(over the palette constants in `tui/palette.rs`) is the **single place hue
lives** for kit content, so the kit can name a role but never a colour, and
magnitude can never land on hue — the encoding is correct by construction. The quantitative encoders are reused, not duplicated: `measure`
calls the generalised `size_bar`/`progress_bar` through `readout_spans`,
`diff` calls the patch body (`diff_body`, the one subject with a module of its own, `tui/diff.rs`), and `fields` plus `render_readout`
both feed the shared `render_field_rows` matrix primitive — so
`render_readout` is one internal caller of the `fields` path, not a duplicate
label-column. The diff header label reads `diff`. What `render_readout` lays
out it does not compose: the headline and fields come from
`record::fault::Readout` ([[internals/provider-fault-recovery|provider faults]]),
which the headless printer renders too, so the two surfaces differ in
presentation and in nothing else.

`render_card_unframed` opens with the single leading blank every block wears; the
data-encoding rail span is prepended by the [[map/exarch/frontend|block]] to the
first content row. A diff-less card the model *surfaced* deliberately renders as
a box with its heading lifted into the top rule, no rail glyph (the frame is its
mark, see [[map/exarch/frontend|frontend]]).

`render_card_framed` boxes the width it is given — the reading measure is the
pane's, capped once by `Scrollback::render_window`, never re-applied per
builder. It takes the box's left indent rather than owning one, so where a card
sits is a property of the placement that asks for it: `CARD_INDENT` (2, prose's
column, so the text inside lands level with a call's effect rows) for the
transcript, and none at all for the session card, which starts — like the
wordmark above it, and like the human's own first typed line — in the column
the rail margin every row carries already opens, rather than in a pad baked
into `data/banner.txt`. The opening is one rail-free `Chrome::Opening`
(`banner::opening`): the session card fills the wordmark-and-eagle's measured
width, so its two edges form one block. `render_pin` is the third
placement, framing in its agent's hue at the register's own margin.

## Block — derived disclosure and aggregation

`BlockKind::Card { card, framed, dial }` (`tui/block.rs`) carries the render
document, a `framed` flag (a surfaced denial is framed; a lone effect is not),
and its `Dial`, the rung it is read at.
Disclosure is **derived**, not named: `BlockKind::card` gives a card a `Dial`
exactly when it holds a `diff` (`Card::has_diff()`), and such a card reads as
its header alone at `Tally`, its first `DIFF_PEEK_ROWS` rows at `Summary` —
the rung it opens at — or the complete diff at `Full`; a card of only
`text`/`fields`/`measure`/`raw` is inert, rendered whole. The rail shape is `▎`
for a file mutation — a run of changes or a kit's diff card — and none for a
framed surfaced card; an observation card folds onto the call above it in its
group rather than carrying its own rail. `magnitude()` is the summed
`Diff::lines` of its diff marks, feeding the rail's value-step; `lines_changed()` exposes the same
total as the matrix's write footprint, distinct from prose volume.

A file change is not a card but a fact, `card/change.rs`'s `Change { path,
outcome, diff }` ([[decisions/261006_a-file-change-is-one-fact|a-file-change-is-one-fact]]),
its `Diff` cut at the source by `Diff::between` (`card/diff.rs`, public for
desktop's diff review) to 2000
rows with exact `added`/`removed` counts. The mirror holds a run of them as
`BlockKind::Changes`: a change joins the run standing at the tail
(`Block::admit_change`, `Scrollback::absorb`) or opens one, and
`tui/diff.rs`'s `changes_body` draws it — each file once in first-touch order,
its changes stacked under one header, every header at every rung, `Summary`
sharing `DIFF_PEEK_ROWS` across the run and `Full` ending a source-cut diff in
`⋮ N more changed lines`. Headless and synod draw one change at a time through
`change_card`, whose `diff` mark carries the whole `Diff`; each renderer
(`diff_body`, `card_stderr`, desktop's `renderMarkCard`, which the change
report shares) heads it with the true counts and marks the cut itself. Every other card is its own block: the scrollback reads a
`Display::Card`'s card once, as the fold opens it, and pushes it as a barrier;
an observation effect instead joins the call the view fold attached it to
(`Delta::Joined`, `Block::join`).

## Machine log

There is no independent operational trace: `record.jsonl`, written
through `record::Emitter` at the seam, is the one durable log. A deliberate
`Display::Card` records the rendered card itself — the mark tree *is* the fact
here — while every other `Display`/`Forensic` record carries only the
structured fact a card renders from, rebuilt fresh by whoever draws it. The
headless stderr condenser (`card_stderr`, `headless.rs`) walks marks
generically off the live bus.

## Kit side

The kit declares data and its level of measurement; the host binds it to visual
variables, and with no host `surface` is the identity, so a kit stays runnable in
a bare ral REPL. The tasks library holds the small constructor so the mark
grammar lives in one ral place: `tasks-card` in `exarch/data/agent.ral` (the
tasks section; the kit owns the status→role mapping, since the host knows
only the closed role set), paired with `tasks-decode`, its inverse over the
same shape. It leads with a strong `text` heading — the same mark
`` exarch-goal `set `` writes — so the framed renderer lifts `tasks` into the top rule and the gauge
below it counts what is `completed`, rather than the label doing double duty as
a title. Every mutator reads the register through `` exarch-tasks `list ``, computes the
new list, and writes it back through
`tasks-sync` — one write point wrapping `` exarch-pins `set ``/`` `clear ``
([[map/exarch/builtins|builtins]];
[[decisions/260803_register-is-read-write|register-is-read-write]]). The card
is the kit's only state; there is no bound list threaded alongside it to drift
from what's pinned.

The agent library has no surfacing constructors: `view-text`, `grep-files`,
and `edit-hash`/`edit-replace` are Rust host builtins
([[map/exarch/io-surface|io-surface]]), their file I/O sunk below the redirect
frame so each is one logical surface. An edit takes its own diff at the edit,
where both texts are already in hand, and surfaces it as a `Change`; a redirect
write becomes the same `Change` in exarch's decoder, diffed between core's two
snapshots. Both are cut at the source and dialled at display. The read
redirect and exec cards are composed from core's I/O events. `agent.ral` carries
only the `-around` readers, the tasks kit, and the goal pins
([[map/exarch/builtins|builtins]]).

One ral constraint shapes the wire format: lists and records are statically
**homogeneous**. Heterogeneous *variant* lists are fine (ral unifies them into a
sum, so `` `card [text, measure, diff] `` typechecks), but within a homogeneous
list every record needs the same fields — so every `text` span carries a `role`
(use `""` for plain ink), and `fields` rows are records `[label:, value:]`, not
positional `[label, value]` pairs (which would force label and value to one
type). `exarch/data/surface.md` teaches the model the marks, the roles, and
this constraint.

## See also

[[decisions/260619_surface-carries-documents|surface-carries-documents]] (the
decision), [[decisions/260618_tui-transcript-as-graphic|tui-transcript-as-graphic]]
(the chrome-side Bertin encoding this extends), [[map/exarch/frontend|frontend]]
(the bus / block / line arm this re-grounds), [[map/exarch/shell-eval|shell-eval]]
(the host sink that decodes the card), [[map/exarch/io-surface|io-surface]] (the
core I/O events the sibling decoder turns into cards),
[[decisions/260803_register-is-read-write|register-is-read-write]] (the encoder
this page's cards feed, and the canonical-form rule it answers to),
[[design/pins|pins]] (the register `` exarch-pins `read` `` answers from),
[[map/exarch|map: exarch]].
