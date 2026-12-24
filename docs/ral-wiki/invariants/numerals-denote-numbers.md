# Numerals denote numbers

**A bare word the numeral grammar accepts, and its kind can hold, denotes that number in every position, and every number has exactly one printed spelling inside that grammar.**

A word that means bytes is quoted: `'007'` for padded digits, `'3.10'` for a version.

A numeral its kind cannot hold denotes no number. As an argument or a redirect's target it is the text written; anywhere else it is refused (`E0010`, or `P0001` as a list position), never silently a `String`.

## Why

- `f 007`, `let x = 007`, `[007]`, `> 007` and `$[007]` all see seven; a position that read the digits instead would be an exception every user carries.
- Classification reads the token alone, never an expected type, scope, handler or the printer, so a word's meaning is visible at the prompt and stable under refactoring.
- Every spelling the one number printer emits is a numeral, so print-then-read is the identity on numbers; read-then-print normalises (`007` to `7`, `.5` to `0.5`, `-0` to `0`). An emitter that renders a numeral-shaped `String` as source quotes it.

## Where

- The grammar is `core/src/syntax/numeral.rs`, read by the lexer and by `WordLiteral::classify`; `is_bare_word` (`core/src/syntax/quote.rs`) quotes any string it would claim. `WordLiteral::TooLarge` is the one finding that a numeral does not fit; `Elaborator::command_word` is the one place that keeps it as text.
- Pinned by `a_printed_float_reads_back_as_itself` (`core/src/syntax/numeral.rs`), `tests/run/lang/numerals.ral` and `display_keeps_the_numeral_grammar` (`core/src/data/finite.rs`).

## See also

[[decisions/260824_a-numeral-denotes-its-number|a-numeral-denotes-its-number]], [[design/words|words]], [[design/types|types]]
