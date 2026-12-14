# Two atoms never touch

**Two atoms with no whitespace between them are a parse error unless the grammar attaches them: an index, a spread, `^`, `!`, or a redirect target.**

## Why

Contact between fragments would be an implicit conversion to text, and a missing space between two arguments would become valid concatenation that no typing can tell from the intended one. The argument and the rejected alternatives are in [[design/words|words]].

## Where

- `Parser::parse_atom` ends every atom with `end_unit`, which refuses a following atom that begins where the last token ends and reports it as `touching` (`core/src/syntax/parser.rs`). The refusal is diagnostic P0002 and names both readings.
- The attachments are the exceptions that must touch: an index key after its base, `...` before its operand, `^` before a name and `!` before what it forces (`attached`); a redirect operator may touch its target.
- Pinned in `core/src/syntax/parser/tests.rs` by `touching_atoms_in_command_position_are_refused`, `touching_is_refused_naming_both_words_and_the_run`, `grammatical_adjacency_still_parses` and `an_attachment_must_touch_what_it_marks`.

## See also

[[design/words|words]], [[invariants/numerals-denote-numbers|numerals-denote-numbers]], [[decisions/260909_expression-block-is-a-lexical-mode|expression-block-is-a-lexical-mode]]
