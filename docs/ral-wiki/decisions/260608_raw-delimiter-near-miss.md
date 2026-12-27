---
status: proposed
---

# A `#\'` near miss errors in value position and is pointed back to from the quote it strands

**A `#`-run followed by `\'` or `\"` is a hard lex error in value position, and after a separator it stays a comment whose span a later dangling quote's diagnostic points back to.**

## Context

- A raw-string opener is a `#`-run immediately followed by `'`; a `#`-run after whitespace not followed by `'` opens a comment to end of line.
- The mistype `#\'` is therefore a comment: the rest of the line vanishes, and **the failure is reported far from its cause**, as L0001 *unterminated* anchored at a later lone `'`, the stray backslash unmentioned. `echo #\'…\'# > f` writes nothing and exits 0.
- Raw strings escape nothing, so `#\'` must not become an opener. The fix is diagnostic, not grammatical.

## Decision

Position discloses intent, so the diagnostic splits on it.

- **Value position** (the comment skip `skip_inline_whitespace` at the head of `next_token`: within a line, or at start of input): a raw string is the natural reading, so the near miss is a hard error with the next free lexer code (L0008), anchored at the `#\'` span, naming the delimiter of that run length (``raw-string delimiter is `##'`, not `##\'` ``), labelled *remove the backslash*.
- **Line-leading position** (the same skip called from `scan_separator`, after a newline or `;`): a comment is the natural reading, so the run stays a comment, but its span is recorded. If a quote later dangles, L0001's one secondary label points at the recorded span (*this `#` opened a comment, not a raw string*) instead of at end of input.
- **The record is cleared on every successful string close**, so it never blames an unrelated later quote.
- One predicate, *a `#`-run followed by `\'` or `\"`*, serves both positions, so rejection and recording cannot drift apart.
- The new error is not incomplete input: `needs_continuation` does not match it, so the REPL reports it at once.

The value-position error assumes that refusing `#\'` with a diagnostic does not change the grammar of comments. If `#\'` must still tokenise as a comment everywhere, the decision reduces to the line-leading back-pointer.

## Rejected

- **`LexErrorKind::Other(msg)`:** carries the message but no stable code and no tailored label.
- **Rejecting a line-leading `#\'`:** changes the grammar of comments.
- **Separate handling of `#\"`:** *remove the backslash* leaves `#"`, still no opener, but the message names the right delimiter, so one arm serves both.
- **Keeping the record past a string close:** blames unrelated quotes.
- **Widening `Report::also` to a list:** a larger change to a shared path than repurposing the one secondary slot.

## Consequences

- `echo #\'…` changes from a silent no-op to an error; nothing else observable changes unless a line-leading `#\'` strands a later quote.

## Where

The sites it would change: `skip_inline_whitespace` and its two callers `next_token` and `scan_separator`, and `hash_opens_quoted`, in `core/src/syntax/lexer.rs`; `LexErrorKind::UnterminatedString` in the same file; `lex_report` in `core/src/syntax/report.rs` ([[map/core/diagnostics|diagnostics]]). See also [[map/core/syntax|syntax]], [[design/words|words]].
