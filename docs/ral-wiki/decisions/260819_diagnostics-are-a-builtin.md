---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [builtin_warn, redirect_refusal, stdout_onto_stderr_is_refused_for_warn]
---

# Diagnostics are a builtin

**A message to the human is its own act, `warn`, not standard output pointed elsewhere, so `1>&2` is refused in the lexer.**

## Context

- `1>&2` has one use, a workaround: bash gives a script no way to say "this line is for the human", so it says "standard output, but over there", in two descriptor numbers and an ampersand.
- **It moves the payload stream, not the line.** Every byte the command would hand its caller goes with it: inside a capture, the whole binding; inside a pipeline, the whole wire. It is safe only where nothing listens, a fact about the call site, not the redirect.

## Decision

- `warn : String → F[Value] Unit` writes the string and one newline to the shell's stderr sink and returns `()`.
- **Its route is `Value`, not `Bytes`**: a diagnostic never joins the byte channel, so a caller binding the payload never receives the message.
- `1>&2` and its short spelling `>&2` are refused in the lexer, which sees both descriptors and knows a bare `>` means fd 1. The message names `warn`, and `2>&1` for a program holding the exchange backwards.
- `2> f` and `2>&1` stay: an external's stderr is not ral's to re-author, and it needs binding and filing. The redirect set is owned by [[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]].

## Rejected

- **Keeping `1>&2` beside `warn`:** two spellings of one act, one of which silently steals the payload.

## Consequences

- `warn` takes one `String` where `echo` takes an argv, so a multi-part diagnostic is one interpolated string.
- No redirect of fd 1 onto fd 2 can be built from source, so no later stage need refuse one.

## Where

- `builtin_warn` (`core/src/shell/builtins/misc.rs`), the `Warn` row of the manifest in `core/src/shell/builtins.rs`.
- `Lexer::redirect_refusal` (`core/src/syntax/lexer.rs`) words the refusal of `1>&2` and `>&2`; pinned by `stdout_onto_stderr_is_refused_for_warn` in the same file.
- `docs/SPEC.md` §9.6, §15.7. See also [[design/builtins|builtins]], [[design/capture|capture]], [[internals/output-capture-and-detachment|output-capture-and-detachment]].
