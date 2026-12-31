# Redirects are the three standard streams

**A redirect names one of the three standard streams, and its type admits nothing else at any tier.**

## Why

ral has no fd plumbing: stdout and stderr go through the shell's own sinks, never the process-global descriptors that the test harness, the REPL and sibling ral threads share. Three streams are the whole mechanism, and an fd prefix in the source only names one. The fd number is eliminated at the lexer, every consumer is an exhaustive case over the sum, and a peer cannot send a redirect naming fd 7: it fails to decode.

## Where

- `Redirect<T>` (`Stdin | Stdout | Stderr | StderrToStdout`), `Redirects<T>` (elaborated and evaluated) and `StderrTarget<T>` in `core/src/syntax/redirect.rs`.
- `REDIRECTS` in `core/src/syntax/lexer.rs` is the table of eight spellings, looked up whole, never parsed numerically; standard error always streams, so `2>` is its one spelling for that; every excluded spelling is refused with advice, as is a `2>` spelling that touches the end of anything but a bare word, where the `2` could be text ([[map/core/syntax|syntax]]).
- Pinned by `redirects_have_exactly_the_eight_spellings` (`core/tests/integration/api/syntax/lexer.rs`).

## See also

[[decisions/260930_redirects-are-bindings|redirects-are-bindings]], [[design/capture|capture]], [[design/words|words]]
