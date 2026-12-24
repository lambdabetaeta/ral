---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [WordLiteral::classify, numeral::shape]
---

# A numeral denotes its number, in every position

**A numeral is decided by a lexical grammar over the token alone, never by the checker, so a bare word means its number in every position.** The rule, its grammar and the one-spelling law are stated in [[invariants/numerals-denote-numbers|numerals-denote-numbers]].

## Context

- ral is implicitly typed and its leaves are bare words, so `007` is where a shell's surface meets an inferred language's discipline: either the grammar or the checker must say what the leaf means.
- ral's other answers put meaning in syntax: the arms of a `case` ([[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]]), the words of an argv ([[design/exec|exec]]), a coercion ([[decisions/260811_a-coercion-is-syntax|a-coercion-is-syntax]]).

## Decision

- **The grammar answers.** The type system stays plain Hindley–Milner: no defaulting on value types, no classes, principal types intact.
- A numeral too large for its kind is refused where its number is wanted and is text only as a word of a command line, where all-digit IDs and hashes stand.
- Quoting a numeral defends against a static, context-free property of the token in front of the reader, not against invisible dynamic content as in bash: deciding whether to quote reads nothing but the word. A word that means bytes is quoted, `'007'`.
- **The sharp edge: `3.10` is the numeral 3.1.** A version or a padded field is quoted, `'3.10'`, and the documentation teaches that example, because it is the one case where intent and grammar disagree and the grammar wins quietly.
- A whole `Float` reaches an external's argv with its point (`3.0`), since argv is rendered by the one printer ([[invariants/exec-argv-is-words|exec-argv-is-words]]); a caller who needs `3` passes an integer.
- **`unit` is not a literal.** A literal whose printed form is nothing has no spelling to read back, so `()` is punctuation beside `[]` and `[:]`, and `unit` is an ordinary word (`echo unit` prints `unit`). The word literals are exactly the numerals, `true` and `false`. `()` renders as itself in the interactive renderer and in interpolation; the REPL echo suppresses unit results so `cd` prints nothing.

## Rejected

- **Uncommitted words decided by the checker,** defaulting at generalisation (unconstrained to bytes, numeric to `Int`):
  - principality is lost: a published scheme depends on where a leaf was generalised;
  - naming stops preserving meaning: `f 007` and `let x = 007; f $x` need not agree;
  - it forces a monomorphism-restriction choice on whether the numeric constraint survives quantification;
  - it needs a joint fixpoint with the route solver's own default ([[internals/type-inference|type-inference]]), two defaulting disciplines on two lattices;
  - a later type error cannot name the word that caused it.
- **A word is a numeral iff it is the canonical rendering of a number** (`007` a string, `7` a number): `007` in arithmetic is no category error, and classification must not depend on the printer; the round trip is a property both owe, never the mechanism of either.
- **Qualified literals with evidence** (`fromInteger`): the principled form of the first alternative, paying none of its costs, but it needs classes, run-time evidence and still a default for unconstrained cases. **Not foreclosed**: if ral grows qualified types, a numeral denoting its number is exactly the integer instance.
- **Head-directed elaboration,** classifying an argument by what its head expects: the elaborator knows builtins and externals but not `let`-bound functions, handlers or PATH, so two mechanisms would decide one question, visibly.
- **Widening the grammar to exponent-only numerals** so every shortest float form reads back: `1e6` is a digest, identifier or field name as often as a number. The printer restores the point instead; the dependency runs from printer to grammar.
- **Forbidding a redundant trailing zero** (`3.10` a string by syntax): removes the sharp edge lexically, but adds a side condition to the grammar while `007` stays a number, so the rule grows and the quoting discipline does not shrink. Kept as an option should version strings bite.

## Where

- `numeral::shape` (`core/src/syntax/numeral.rs`) is the grammar; `WordLiteral::classify` (`core/src/syntax/ast.rs`) applies it to a bare word.
- See also [[design/types|types]], [[design/words|words]], `docs/SPEC.md` §3.6, §4.3.
