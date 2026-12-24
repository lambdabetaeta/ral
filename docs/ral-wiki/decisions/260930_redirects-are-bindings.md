---
status: active
amended_by: [decisions/261006_a-file-change-is-one-fact]
verified_at_commit: 21dcee55
verified_at_date: 2026-12-17
anchors: [Redirects::bind, check_outputs, RedirectState, with_redirects, Sink::same_destination]
---

# Redirects are bindings

**A redirect list binds each of stdin, stdout and stderr at most once, position-free, and one interpreter, `RedirectState`, serves every shape that carries one.** The redirect type is [[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]].

## Context

- Two interpreters read one redirect list and disagreed: a compound block and a fused external gave `> a > b` and `2>&1 > f` different meanings. The language had no rule, only two implementations.

## Decision

- **A list is a set of bindings.** `Redirects` holds one optional binding per stream, and `Redirects::bind` refuses a second at parse time, caret on the second redirect: *standard output is redirected twice; which one do you mean?* `> a > b`, `2> e 2>&1`, `2>&1 2> e` and `< a << b` are not programs.
- **A regular file takes one stream.** `> f 2> f` is refused at run time, before either output is opened, under any pair of modes and any two names of one file; the message offers `2>&1`. The two ask for different things of one file, since `>` stages and `2>` streams, and even two appends would report one file's change as two. A device or a FIFO has no content to overwrite and takes both.
- **`2>&1` is position-free**: it binds stderr to stdout's destination, so `2>&1 > f` and `> f 2>&1` are one command.
- **One interpreter.** `RedirectState` opens the targets and installs the sinks for a fused external and a redirect block alike, in one fixed order (stdin, stdout, stderr), so both read a list the same way and the audit order is canonical.
- **An external gets a `>` file as its own descriptor**, with no pump thread between, and `2>&1` stays a `dup2` when stderr's sink is stdout's destination, so `let x = sh -c 'echo err >&2; echo out' 2>&1` is `"err\nout"`.
- **A streaming write is committed at its open**, even if the body fails; only an atomic `>` can be aborted. `2>` always streams. The report is made when the frame settles, so it can say what landed ([[decisions/261006_a-file-change-is-one-fact|a-file-change-is-one-fact]]).
- **A pipeline stage with redirects runs as a thread stage** through the same `RedirectState`; a direct external stage has none.
- **Dup cycles cannot be written**: the lexer refuses `1>&2` ([[decisions/260819_diagnostics-are-a-builtin|diagnostics-are-a-builtin]]), and an identity dup binds nothing.

## Rejected

- **POSIX left-to-right fold:** makes `2>&1 > f` and `> f 2>&1` differ for reasons a reader must simulate, and opens `a` in `> a > b` to truncate it for nobody.
- **Last wins:** total, but the dead redirect still costs an open with side effects (a truncation, an audit observation), and a doubled redirect typo is silently accepted.

- **Merging `> f 2> f` into one write:** whichever mode wins, the other redirect does not do what it says. Staging withholds diagnostics and loses them when the command fails; streaming gives up the atomic `>`. `2>&1` already says that stderr takes stdout's mode.

## Consequences

- POSIX `cmd 2>&1 2>/dev/null` is refused; write `2>/dev/null`.

## Where

- `Redirects::bind` (`core/src/syntax/redirect.rs`) refuses a second binding; `check_outputs` (`core/src/shell/exec/redirect.rs`) refuses a second stream to one file, by `Located::same_file`.
- `RedirectState` and `with_redirects` (`core/src/shell/exec/redirect.rs`) are the one interpreter; `Sink::same_destination` (`core/src/io/sink.rs`) decides when `2>&1` stays a `dup2`.
- See also [[design/words|words]], `docs/SPEC.md` §9.6.
