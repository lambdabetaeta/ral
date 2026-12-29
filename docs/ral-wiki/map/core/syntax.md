---
generated_at_commit: 99206dd03
generated_at_date: 2026-12-29
covers_paths: [core/src/syntax.rs, core/src/syntax/ast.rs, core/src/syntax/elem.rs, core/src/syntax/highlight.rs, core/src/syntax/lexer.rs, core/src/syntax/numeral.rs, core/src/syntax/op.rs, core/src/syntax/parser.rs, core/src/syntax/parser/, core/src/syntax/pattern.rs, core/src/syntax/quote.rs, core/src/syntax/redirect.rs, editors/]
---

# Map: core / syntax

**`core/src/syntax/` turns bytes into the flat surface AST and is the only layer that sees raw text.** Elaboration is the next phase ([[map/core/elaboration|elaboration]]); the ladder is told in [[internals/compilation-ladder|compilation-ladder]], the grammar in `docs/SPEC.md` §3 and §16.

- `syntax.rs` — module root. `Name = Arc<str>`, `CONTROL_OPERATORS` (nine: `try`, `exits`, `guard`, `within`, `grant`, `audit`, `spawn`, `gather`, `use`; [[design/control-operators|control operators]]) and `FLOW_KEYWORDS` (`if`, `elsif`, `else`, `let`, `return`, `case`); `is_control_operator` and `is_keyword` are the one vocabulary the parser, checker and highlighters read. `NESTING_DEPTH_LIMIT` (64) bounds lexer delimiter depth and parser descent across every recursive value production (tag payloads included); term walks beyond it run on the compile stack ([[invariants/a-term-walk-runs-on-the-compile-stack|a-term-walk-runs-on-the-compile-stack]]).
- `lexer.rs` — `lex` returns `Lexeme<'s>` values carrying source-borrowing `Token<'s>` payloads; `lex_open` uses `EofPolicy::AllowOpen` without inventing closing tokens.
  - `scan_text` reads the text of a `"…"` up to a splice, borrowed unless it holds an escape; `scan_escape` holds the escapes.
  - `DelimKind` (`Brace`, `Bracket`, `Expr`), the innermost open delimiter, is the lexer's only mode: it decides whether a newline separates, whether `,` punctuates, and whether `<` `>` `<=` `>=` `!=` `&&` `||` and the arithmetic characters are `Token::Op(Operator)` (only inside `$[…]`).
  - `ends_unit` and `opens_comment` are its one other memory: a `#` where a unit just ended is refused.
  - `REDIRECTS` is the table of the eight redirect spellings and their tokens; `Display` reads it too ([[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]]).
  - `fence_level` is the fewest `#`s a `'…'` fence around a body needs, found in one pass.
  - `scan_splice` lexes a `"…"` interpolation as the tokens it would be outside the string; `scan_dollar` refuses a `$` that opens nothing, and `bash_parameter` `$0`, `$@`, `$?` and kin.
  - Bare words are shaped once, by `Word::{Abbrev, Path, Plain}`, under `PathRules`.
- `parser.rs`, `parser/` — `parse` and `parse_with` return source-borrowing statement lists; `Parser<'s, 't>` borrows token slices separately, including expression and splice substreams.
  - Form readers: `parse_control_op`, `parse_options`, `parse_index_key`, `parse_entry_value`, `parse_binder`. `parse_expr_prec` is the Pratt parser for `$[…]`.
  - `glued` is the one adjacency primitive; `end_unit` applies the words rule once per unit and raises `ParseErrorKind::Touching`; `eat_comma` applies it to a separating `,` ([[design/words|words]], [[invariants/atoms-never-touch|atoms-never-touch]]).
  - `signed_numeral` slices the source across a touching sign and numeral inside `$[…]`.
  - `require_continuation` is the one place a missing stage, branch or body is reported, incomplete only at end of input; `eat_continuation` skips newlines after a trailing `|` or `?`.
  - `parse_command` keeps a call's arguments, spreads and redirects as one list of `Operand`s in written order; any other stage's redirects follow it in `Ast::Redirected`. `bind_redirect` refuses a second binding of a stream ([[decisions/260930_redirects-are-bindings|redirects-are-bindings]]).
  - `shell_assignment` refuses a `name=value` head.
- `ast.rs` — the flat surface AST (`Ast<'s>`, `Stmt<'s>`, `Head<'s>`, `Operand<'s>`, `ScopeAst<'s>`, `Word<'s>`). `Word::{Plain, Path}`, variable names and tag labels borrow source text; string literals and labels in record, option and index expressions use `Cow<'s, str>`. A plain word is its text and `Ast::Int` and `Ast::Float` are the number leaves of `$[…]` ([[invariants/a-word-is-its-text|a-word-is-its-text]]). `$[…]` leaves no node.
- `numeral.rs` — the one numeral grammar (`prefix`, `shape`), read by the lexer, `signed_numeral`, the parser's number mode and `heads_command`.
- `elem.rs` (`Elem`, one element or a spread, of a list or an argv; `Keyed`, a key and its value or a spread, of a record or a map), `op.rs` (`BinaryOp`, `ArithOp`, `CompareOp`, `EqOp`), `pattern.rs` (`Pattern`, `FieldPattern`), `redirect.rs` (`Redirect`, `Redirects`, `StderrTarget`, `StdinSource`, `WriteMode`) — shared surface vocabulary living below [[map/core/ir|ir]] so `syntax` and `fact` never depend on `ir`.
- `quote.rs` — `is_bare_word`, `quote_word`, `heads_command` and `is_abbrev_word`, what the lexer and parser read back as text, as a head or as a `~`/`xdg:` path; `quoted` is the one quotation, a raw fence at least a floor wide, or, for a string with a hidden character, `"…"` with that character escaped. `one_word` spells touching atoms as one `"…"`, or nothing where they would read as another text. `is_hidden` holds for a bidi control and for any control character but newline and tab; `is_bare_word` refuses them too. `printable` spells a name on one line of a list. The REPL's completion, the `ral-quote` builtin and the value printer (`data/print.rs`) all quote through `quoted`.
- `highlight.rs` — `classify(src)` cuts `src` into slices, each with the `Class` the lexer gives it, for the exarch and synod highlighters.
- `report.rs` — turns a `ParseError` into a `Report`; mapped in [[map/core/diagnostics|diagnostics]].
- `editors/` — tree-sitter and TextMate grammars approximating this surface; the lexer and parser define it, and each grammar's README records regeneration.

`join_continuation`, which folds REPL lines into one source, lives in `ral/src/repl/frontend/minimal.rs` ([[map/repl/frontend|frontend]]).
