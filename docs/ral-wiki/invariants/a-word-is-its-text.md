# A word is its text

**A plain word is its own text in every position, `true`, `false` and a path headed by `~` or `xdg:` apart; a number is written in `$[…]`, and has exactly one printed spelling inside that grammar.**

## Why

- `f 007`, `let x = 007; f $x`, `[007]` and `> 007` all see the three characters; a position that read the digits instead would be an exception every user carries.
- Classification reads the token and the enclosing brackets alone, never an expected type, scope or handler, so a word's meaning is visible where it stands.
- What the printer writes reads back, so print-then-read is the identity on printed data; read-then-print normalises a number's spelling (`$[007]` to `7`).

## Where

- `core/src/syntax/numeral.rs` is the grammar, asked by `Parser::parse_word` in number mode (`core/src/syntax/parser.rs`), by `heads_command` (`core/src/syntax/quote.rs`) at a head, and of an index key.
- Pinned by `a_plain_word_is_its_quoted_text` and `a_printed_value_reads_back_as_itself` (`core/tests/integration/api/words.rs`), and `a_numeral_is_a_number_in_an_expression_alone` (`core/src/syntax/parser/tests.rs`).

## See also

[[decisions/261225_a-bare-word-is-text|a-bare-word-is-text]], [[design/words|words]], [[design/types|types]]
