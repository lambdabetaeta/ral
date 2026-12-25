---
status: active
verified_at_commit: f3451e433
verified_at_date: 2026-12-25
anchors: [numeral::shape, parse_expr_block, heads_command]
---

# A bare word is its text

**A plain word is its own text, and a number is written in `$[…]`.** The rule is stated in [[invariants/a-word-is-its-text|a-word-is-its-text]].

## Context

- ral is implicitly typed and its leaves are bare words, so `3.10` is where a shell's surface meets an inferred language's discipline: something must say what the leaf means.
- If a word of digits is a number, a program receives the number's one spelling and not the word written: `007` arrives as `7` and `3.10` as `3.1`.
- Naming must preserve meaning: `prog W` and `let v = W; prog $v` are one program.

## Decision

- **A plain word `W` is `'W'`,** whatever it looks like. The exceptions are `true`, `false` and a word headed by `~` or `xdg:NAME`; `()` is punctuation.
- **In `$[…]` a word shaped like a numeral is that number,** also in its parentheses, lists, records and tags, down to the next `{`, where program text begins again. So one `$[…]` serves a whole literal. The block leaves no node; the number is a leaf.
- **A word at the head of a statement** names a program unless it is shaped like a numeral; then it is a value, so `let version = 3.10` binds the text and `^7` runs a program.
- **A status and a written position read text:** `exit 1`, `[status: 2]`, `$xs[0]`. A status is read as `int` reads ([[decisions/260930_operators-are-kinded|operators-are-kinded]]).
- **The printer writes each number inside a value in its own `$[…]`,** so what the prompt prints is one word that evaluates to the value.

## Rejected

- **A numeral denotes its number in every position, with `007` and `3.10` quoted:** the grammar wins silently over intent, and a program's argument is respelled unless its author knows to quote.
- **Refusing only the numerals that would lose their spelling** (`3.10`, `007`, `+5`) and keeping `5` a number: nothing is ever silent, but whether a word is a number still hangs on its digits. `3.12` installs a Python where `3.10` is refused, versions sort as decimals, and the grammar follows the number printer.
- **Uncommitted words decided by the checker,** defaulting at generalisation:
  - principality is lost: a published scheme depends on where a leaf was generalised;
  - naming stops preserving meaning: `f 007` and `let x = 007; f $x` need not agree;
  - a later type error cannot name the word that caused it.
- **Qualified literals with evidence** (`fromInteger`): needs classes, run-time evidence and a default for unconstrained cases.
- **Head-directed elaboration,** classifying an argument by what its head expects: the elaborator knows builtins and externals but not `let`-bound functions, handlers or PATH, so two mechanisms would decide one question, visibly.

## Consequences

- **JSON keeps the difference, silently.** `to-json [port: 5432]` writes the string `"5432"`; the number is `$[[port: 5432]]`.
- **Text has no order.** `< > <= >=`, `sort-list`, `max` and their kin take numbers; `sort-text` sorts text as a map sorts its keys.
- A function that wants a number is given `$[…]`: `nth $[2] $xs`. A program takes words, so `head -n 5` stays.
- A `?` or `try` around a decoder catches a refusal at the decode, so a `[port: 5432]` default no longer stands for an `Int`.

## Where

- `numeral::shape` (`core/src/syntax/numeral.rs`) is the grammar; `Parser::parse_word` reads it in number mode, which `parse_expr_block` sets and `parse_block` clears (`core/src/syntax/parser.rs`).
- `heads_command` (`core/src/syntax/quote.rs`) says which bare word at a head names a program.
- Pinned by `a_plain_word_is_its_quoted_text` (`core/tests/integration/api/words.rs`).
- See also [[design/types|types]], [[design/words|words]], `docs/SPEC.md` §3.6, §4.3.
