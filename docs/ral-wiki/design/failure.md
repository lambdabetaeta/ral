# Failure: status, not truth

**Failure — a raised error or a nonzero status — propagates until `?`, `try` or `guard` handles it; truth is an inert [[design/types|`Bool`]] that only `if` reads; the two never cross.** A shell conflates them; ral keeps them on separate axes.

- Returning `false` is a successful command. The `Bool` is the command's value, raises nothing, and never drives `?` or `try`.
- `if` branches on truth and rejects a non-`Bool` condition as a type error. `try` branches on success.
- A script whose last statement is `false` exits 0 ([[invariants/status-is-a-function-of-the-ending|status-is-a-function-of-the-ending]]).

## Recovery

**`?` is a fallback chain: the first success wins.** `a ? b ? c` tries each arm left to right and returns the first that does not fail.

- Only a failure falls through. `exit` and a stop pass out of the chain.
- If every arm fails, the last failure propagates. All arms share one return type.
- `?` elaborates to nested `try`. An arm is a computation like a statement, so a block written as one is a value, as a name holding it is: `!{…}` runs it.

**`try` turns failure into data, and is ral's only command-level `||`.** `try B H` runs `B`; on success it returns `B`'s value, on failure it calls `H` with the closed record `[frame, message, status, site]` and returns `H`'s value. Both outcomes have one type.

- **It handles a producer**, as do `exits` and `?`: body and handler are each `F A`, as in Plotkin and Pretnar. A handler takes over the continuation of a returner. The continuation of a function is an argument, which a failure has no place in, so to handle there is to handle under the λ, and the program writes that: `{ |x| try { f $x } { |e| g $x } }`. A `try` at a function type was judged, three ways, and left. Dropping the `try` as its body takes an argument breaks η. Letting arguments past the frame takes one from beneath it, which is no transition of a CEK machine. Elaborating `try M h` to `λx. try (M x) (λe. h e x)` needs the type, which `retry` does not have, and would leave inference to choose between types of which none is most general.
- It catches failures and nothing else: `exit` and a stop bypass it ([[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]]).
- No `||` joins commands: it would force a precedence against `?` and `|` for a case `try` covers. The `||` inside `$[…]` is a `Bool` connective that never inspects command success.
- `attempt` and `retry` are prelude code over `try`; `attempt` discards both result and failure, and `retry` tail-calls its body on the final attempt without `try` so the last failure's typed cause and live span survive untouched.

**`guard A K R` acquires a resource, calls `K` on it, then calls `R` with the resource and the body's ending.** `R` observes the ending, `` `ok | `err record | `exited n | `stopped cause ``, and cannot consume it: no returned value suppresses a halt, and a release that halts pre-empts it ([[invariants/a-release-cannot-consume-the-ending|a-release-cannot-consume-the-ending]]). Log-and-continue belongs inside the release, as `try`.

## An exit status that is an answer

**A status is an answer where `exits` lists it, and ral's own failures never have the 1 that is "no".** `exits N B H` runs `B`; if `B` fails with a status listed in `N`, `H` receives the number. Any other ending passes untouched, with its cause, place and advice. A shell's `if grep` takes a bad pattern, a missing program and a refused read for "no match"; here each still fails.

- `passes B` is the test: `true`, `false` for 1, or the failure of a test that broke. `tolerate N B` lets a listed status count as success. Both are prelude code over `exits`.
- A stated failure counts as an exit does, so a stand-in for `test` written in ral can say "no".
- `exit` is caught by nothing: a library that gives up would else read as `false`.
- The body's whole extent counts, as it does for `try`, and a pipeline reports its first failing stage. To let a broken stage outrank an answer would, in every other pipeline, replace "`git` exited with 128" by "`from-json` read nothing".
- `passes` takes a command. A function that returns a `Bool` gives the answer already, so it is refused by type.

## What a failure is

A failure is one reason and one provenance (`Place`); its message (including any resolved boundary-admission `WitnessSite`) and status are projections, and a program reads only the projection. A program is not shown the reason: branching on it would bind programs to Rust's taxonomy of causes and make the checker carry its type.

- `fail [status: n, message: m]` raises a stated failure; there is no default status. By the custom of `grep`, `test` and `diff`, a program keeps 1 for "no" and 2 for trouble.
- `raise e` takes any record, caught, changed or hand-built, as it stands. Both refuse status 0 and a status above 255. The typed cause and its advice do not survive a handler ([[invariants/raise-states-a-failure|raise-states-a-failure]]).
- A failure of ral's own has the status 125, in ral, in Rust and at the process edge, so a grant that denies `grep` is never its "no".
- `frame` is provenance, not a subject: it may name an operation such as `index`, and a process failure names its own program.
- Downstream host failures cross into core through `HostCause` as opaque `HostFailure` (`host`, `message`, `advice`), and a source rejected before evaluation is always a static diagnostic rather than a runtime failure ([[invariants/core-names-no-host|core-names-no-host]]).
- An external's failure is classified in one place per stage, and blame follows where the failure arose, not its errno ([[internals/an-external-end-to-end|an-external-end-to-end]], [[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]).
- The exit-status table lives in [[design/endings|endings]].

## Where it propagates

- A written sequence or `let` halts at the first failure.
- A [[design/pipelines|pipeline]] fails whole on any stage failure, bar a stage ral ended because its reader was gone ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- `for` and `map` stop iterating on a failing body.
- A loose worker's failure reaches a program only through `await`, `race` or `poll`; a batch script is a gather, whose workers' failures are its own ([[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]]).
- An unhandled failure at the top of a run exits with the status derived from its reason ([[design/endings|endings]]).
- A stop is not a failure: cancellation is read at polls and passes every `try` ([[internals/cancellation|cancellation]]).

## Transactional runs are rejected

A failed run keeps every binding and effect that landed before the failure ([[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]]). A script's statements spawn processes, write files and spawn workers, and nothing journals them. A rollback that reverted the `let`s while the written file stayed on disk would be worse than none: the name would vanish and its effect would persist, so a caller could no longer name what it caused. Only a panic restores the run's entry checkpoint.

See also [[design/exec|exec]] (failure is an operation's exceptional outcome), [[design/control-operators|control-operators]], [[design/cbpv|cbpv]]; `docs/SPEC.md` §7, §8.4–§8.7.
