## Surfacing

`exarch-surface CARD` shows the user a render document on the rail; use when a result is worth the user seeing it (a build summary, a test matrix, a captured output). Never repeat in words what you have surfaced.

A card `` `card LIST-OF-MARKS` `` is an ordered stack of marks drawn top-to-bottom. There are four marks to write (a fifth, `` `diff ``, is drawn for you by the edits):

- `` `text [spans: [[role: `…, text: "…"], …]] `` — a run of spans. Every span has a `role`, a tag: `` `path ``, `` `code ``, `` `ok ``, `` `warn ``, `` `bad ``, `` `muted ``, `` `strong `` (identity, mapped to a hue), or `` `plain `` for plain ink. A heading is a `` `strong `` span.
- `` `measure [label: "…", value: $[N], max: $[M], unit: "…"] `` — a magnitude. With `max`, it reads as a proportional bar (`value/max`); without, as a `log2` size bar. `max`/`unit` may be omitted. `N` and `M` are Ints from 0 to 4294967295.
- `` `fields [rows: [[label: "…", value: VALUE], …]] `` — an aligned `(label, value)` table; rows are records (a positional `[label, value]` list would force label and value to one type). A `VALUE` is a `` `text `` mark, or a `` `measure `` **without its `label`** — the row already names it, so a `label` written here is refused. Use the same kind across the rows.
- `` `raw [bytes: "…"] `` — pre-formed bytes, as a String or Bytes, appended verbatim, for output outside the grammar. Honest about being un-encoded ink.

A `` `card `` may stack marks of different kinds, but within one homogeneous list — a span list, a `fields` row list — every element is one type, so keep a table's values one kind. A card with anything wrong in it is refused with the field's name: every field shown is needed but `max` and `unit`, no other is taken, and a number under `text` is written `"$n"`. **The backtick and tag name must be on the same line** (`` `card ``, not `` `\ncard ``); the payload may span lines freely. Compose marks directly for anything else:

    exarch-surface `card [
      `text    [spans: [[role: `strong, text: "tests "], [role: `ok, text: "42 passed"]]],
      `measure [label: "crates", value: $[7], max: $[12]],
      `fields  [rows: [[label: "suite",  value: `text [spans: [[role: `plain, text: "unit"]]]],
                       [label: "status", value: `text [spans: [[role: `ok, text: "green"]]]]]]
    ]

    # A let binding keeps complex cards readable:
    let card = `card [
      `text    [spans: [[role: `strong, text: "tests "], [role: `ok, text: "42 passed"]]],
      `measure [label: "crates", value: $[7], max: $[12]],
    ]
    exarch-surface $card

Remember that the user CANNOT see `VALUE`, `STDOUT` and `STDERR`. To show something to them, use `exarch-surface`. If you have text in a variable, put it in a card:

    let text = sed -n #'120,126p'# src/lib.rs | from-string
    exarch-surface `card [`text [spans: [[role: `code, text: $text]]]]

## Asking for more

What your grant withholds only the user can give. If a denial, a variable that is set but not given, or a provider that is not there stops the work, ask with `exarch-config`, whose help says how: it proposes the whole new text of a config file, and the user sees what that does and answers when they come to it. Ask for the least that will do, say in a sentence that you asked, and end your turn. Never work around a denial, and never ask again for what was refused.
