# Codecs: the typed crossing between bytes and values

**A program crosses between bytes and values only by naming a codec: a decoder reads to EOF and returns data, an encoder writes, and every line reader shares one line rule.**

- A decoder is a computation `from-X : Returns A`. An encoder is a command, `to-X : A → Command`; only `to-csv` takes a second argument, its columns first.
- The two directions share a format, not a value type: CSV decoding returns text cells even when encoding writes numbers or booleans.
- Each codec is its own builtin, so a misspelt codec fails at command lookup ([[design/builtins|builtins]]).
- Formats, cell rules and error strings are catalogued in `docs/SPEC.md` §9.3 and §15.6.

## Decoders

- A decoder takes no argument: it reads stdin, whether from `< file`, the left stage of a pipeline or the terminal. Passing a value is a type error raised before the call, and its hint names the fix: encode the value and send the bytes through, `to-string $s | from-json`.
- A decoder ends a pipeline ([[design/pipelines|pipelines]]). Bind its result and apply the next function to the value.
- **A decoder reads to EOF and returns a value, and a value holds no reader.** Every decoder is whole-buffer, `from-lines` included. A lazy line sequence would be a value still owing reads on a producer running past the boundary that ends it.
- The one codec that streams is a fold. `fold-lines : ∀α ν. U(α → String → F^p α) → α → F^ν α` holds one buffered reader across calls to the step. Each call returns the next accumulator and its output passes through.
- The decoders: `from-bytes` (no decoding), `from-string` and `from-line` (strict UTF-8, the latter stripping one terminator), `from-lines`, `from-json`, `from-jsonl`, `from-json-at` (a value at a path given as reference tokens, never a pointer string) and `from-csv` (`[columns: …, rows: …]`: the header's names in the file's order, and header-keyed rows, every cell a `String`, read by a strict quoting grammar of ral's own).
- **A structured decoder is a boundary.** `from-json : ∀α:nonunit. Returns α`, but its `α` is weak and the decoder admits its value against the type the checker solved, so what fails is the decode, naming the pointer and the line of the use that fixed the shape. A decoder never converts. A JSON number's spelling decides its kind: without `.`, `e` or `E` it is an `Int`, and an integer outside 64 bits is refused by name, never rounded through a `Float`; any other is the nearest finite `Float`. The result is data at every depth ([[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]).

## Encoders

- `to-string`, `to-json` and `to-line` are `∀α:data. α → Command`; `to-lines` and `to-jsonl` are `∀α:data. [α] → Command`; `to-csv` is `∀α:data. [String] → [α] → Command`. Only `to-bytes` (a `Bytes`, written unchanged) and `ints-to-bytes` (a list of `Int`, 0 to 255) are monomorphic.
- An encoder writes to stdout: in a pipeline the write feeds the pipe, and at a bind it is captured like any command, so `let e = to-json $x` binds the encoded text ([[design/capture|capture]]).
- Every element encodes before a byte is written, so a refused element names its index and leaves the channel empty.
- `to-json` encodes structurally: records and maps as objects, lists as arrays, `Unit` as `null`, a variant as `{"tag": …, "payload": …}`, `Bytes` as an integer array. A `String` stays a string, digits or not: `[port: 5432]` is `{"port":"5432"}` and `$[[port: 5432]]` is `{"port":5432}`. A function, block or handle has no JSON image and is refused.
- **JSON has no depth limit in either direction.** `to-json` writes data of any nesting and `from-json` reads it back. A number beyond a 64-bit float's range is a number error naming it, not a syntax error.
- `to-csv` takes the columns, then record or map rows, and writes those keys of each row in that order; a row may hold others, but not lack one. Cells are `String`, `Int`, `Float` or `Bool`. A record's written order is not data, so the order is a list that `from-csv` returns and `to-csv` takes, and an empty table keeps its header ([[design/records-and-maps|records-and-maps]]).

## One line rule

**A line ends at `\n` or `\r\n`, and one function strips it.**

- Exactly one `\r` belongs to the terminator: `a\r\r\n` is the line `a\r`. A lone `\r` is text. The final line need not be terminated, and each line strips its own terminator.
- *Line readers* — `from-lines`, `from-jsonl`, `fold-lines`, `lines` and the prelude filters over them — split through one reader generic over its byte source, so stdin and a string agree by construction.
- *One-terminator strippers* — capture, `from-line`, `ask` and the REPL's captured display text — remove at most one terminator: `a\r\n\r\n` becomes `a\r\n`.
- *Writers* — `to-line`, `to-lines`, `to-json`, `to-jsonl`, `echo` — emit `\n` only. Reading accepts both endings; ral's own output has one spelling.
- `from-lines ∘ to-lines` is the identity on lists whose elements contain no `\n` and do not end in `\r`.

## Strict UTF-8

- Every text decoder and a captured external command refuse invalid UTF-8 with an error that points at `from-bytes`, because a `String` or JSON value computed with must not carry a replacement character. The line readers name the line.
- Losing bytes is asked for by name: `str` of a `Bytes` value.

See also [[design/types|types]], [[design/cbpv|cbpv]], [[map/core/builtins|builtins]], [[map/core/process|process]]. Formal rules: `docs/SPEC.md` §9, §15.
