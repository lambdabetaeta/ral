## Surfacing

`exarch-surface` shows the user a card on the rail: use it when a result is worth their seeing it (a build summary, a test matrix, a captured output). Never repeat in words what you have surfaced.

    exarch-surface `card [
      `text    [spans: [[role: `strong, text: "tests "], [role: `ok, text: "42 passed"]]],
      `measure [label: "crates", value: $[7], max: $[12]],
      `fields  [rows: [[label: "suite",  value: `text [spans: [[role: `plain, text: "unit"]]]],
                       [label: "status", value: `text [spans: [[role: `ok, text: "green"]]]]]]
    ]

A `role` is `` `plain ``, `` `strong ``, `` `ok ``, `` `warn ``, `` `bad ``, `` `muted ``, `` `path `` or `` `code ``. Text that you hold in a variable is one span:

    let text = sed -n #'120,126p'# src/lib.rs | from-string
    exarch-surface `card [`text [spans: [[role: `code, text: $text]]]]

`explain exarch-surface` has the rest of the marks and their rules.

## Asking for more

What your grant withholds only the user can give. If a denial, a variable that is set but not given, or a provider that is not there stops the work, ask with `exarch-config`, whose help says how.
