---
status: active
verified_at_commit: 7e3e0408c
verified_at_date: 2026-12-25
anchors: [Token::Op, Operator, operator_prefix, DelimKind::Expr, parse_expr_prec, parse_expr_operand, numeric_operand, parse_bang, parse_expr_block]
---

# `$[…]` is a lexical mode, not a sublanguage

**`$[…]` is a lexical mode in which operator spellings are tokens; its operands are the ordinary atoms of the value grammar, its five operator forms are plain `Ast` variants, and the block leaves no node.**

## Context

A second expression language sat beside the first: an `Expr` enum whose leaves duplicated `Ast`'s, each with its own elaborator arm. Its Pratt parser admitted only those leaves, so `$[$s == 'quit']` was a parse error though `==` is structural on every value. `<` and `>` arrived as redirect tokens the parser reinterpreted, so `2>3` lexed `2>` as a descriptor; `&&` and `||` were fused from single characters by a post-pass; and `!=`, `<=`, `>=` lexed as words everywhere.

## Decision

- **The lexer's whole context is the innermost open delimiter.** Inside `DelimKind::Expr`, as inside `[…]`, newlines are whitespace and `,` is punctuation; in addition the operator spellings `+ - * / % == != < > <= >= && ||` lex as `Token::Op`, and the arithmetic characters end a word, so `$[1+1]` is a sum with no spacing rule. A numeral is read whole through its exponent sign (`1.5e+3`). The next `{` restores command mode, so `$[!{wc -l < f} > 1]` reads a file inside and compares outside.
- Outside `$[…]`, `>` begins a redirect, `1+1` is a word, and `&`, `&&` and `||` are refused with a message naming ral's form: `spawn`, a newline or `;`, and `?`.
- **Operands are atoms.** An operand is a parenthesised expression, prefix `-`, prefix `not`, or any atom: `$[$s == 'quit']`, `$[!{f}[k] + 1]`, `$[[1][0] * 2]`. Which values an operator accepts is the type system's question.
- **It is also the one place a word is a number.** A word shaped like a numeral is one from `$[` down to the next `{`, through parentheses, lists, records and tags ([[decisions/261225_a-bare-word-is-text|a-bare-word-is-text]]).
- The price is that `$[x + 1]`, a dropped `$`, means `"x" + 1`. A bare non-numeral word is never a number, so under `-`, arithmetic and ordering the parser refuses it and asks whether `$x` was meant; `==` and `!=` are exempt, since comparing with a bare-word string is legitimate.
- **No node for the block.** `Ast::{Binary, Negate, Not, And, Or}` carry `Spanned` `Ast` operands; `$[1.5]` is the number leaf `1.5`.
- **A splice in a string is the token stream of the same text outside it**: `"!{f}[k]"` is `!{f}[k]`. `!` reaches over a dereference's keys (`!$p[tail]` forces the field) while a forced block is indexed after (`!{cmd}[k]`); that rule is grammar in `parse_bang`. In a string, `$(name)` takes nothing after it, so `"$(red)[$host]"` is a colour then text; every other splice takes `[key]` groups. With touching words an error ([[design/words|words]]), `$(name)` is the one mark for the end of a name.

## Rejected

- **Keeping the redirect reinterpretation with better diagnostics:** every further glued spelling would want its own special error.
- **Lexing `&&` and `||` as words everywhere:** `a && b` would run `a` with two arguments, the bash reflex succeeding silently.
- **A numeric subset of atoms as operands:** more grammar to say what the checker says, and `==` on strings stays unwritable.

## Where

- `Token::Op(Operator)`, `operator_prefix` and `DelimKind::Expr`: `core/src/syntax/lexer.rs`.
- `parse_expr_prec`, `parse_expr_operand`, `numeric_operand`, `parse_bang`, and `parse_expr_block`, which returns the expression's own `Ast`: `core/src/syntax/parser.rs`.
- `Ast::{Binary, Negate, Not, And, Or}`: `core/src/syntax/ast.rs`. See also [[map/core/syntax|syntax]].
