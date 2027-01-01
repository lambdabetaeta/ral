# Grades and capture: values at `let`

**Only a binding — a `let`, a forced block that stands as a value, or a `guard`'s acquisition — turns a command's output into a value, and it decides once, from the right-hand side's inferred head, reading left to right.** The decision works through blocks, calls and names: `let f = { hostname }; let host = f` binds the host name.

## Grades classify producers, not effects

A *grade* says how a computation produces its result, not whether it writes.

- `F^p A` produces a value; `F^w Unit` is a command and produces output. Unit is written `()` in programs.
- **`F^w A ⇒ A = Unit`** ([[invariants/output-grade-pairs-only-with-unit|output-grade-pairs-only-with-unit]]). A scheme pairs each grade variable with one payload type. The grade is needed all the same: a command and `return ()` both return `()`, and a `let` binds them differently ([[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]]).
- A sequence takes its tail's type, not a combination of its effects: `{ echo pre; return $[5] }` returns an integer while writing `pre`.
- There is no grade multiplication and no order on grades: they are producer kinds, not an effect monoid ([[related/call-by-push-value|call-by-push-value]]).

## Where grades come from

- **`w`: commands.** Externals, argv builtins such as `echo`, and builtins declared to write.
- **`p`: value demands and boundaries.** A parameter such as `filter`'s predicate demands a value. Checked boundaries (`from-json`, `from-csv`, `env`) supply data, so their grade is `p` and joining one with a command does not turn the data into `()` ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]).
- **A `let` fixes an undecided grade to `p`.** A payload whose type excludes `Unit` already entails `p`.
- **Fresh grades: every other producer.** `return`, primitives, `~`, `spawn`, `audit`, ordinary builtin results, the text and byte decoders (`from-bytes`, `from-string`, `from-line`, `from-lines`), and a stdout redirect `M > f : F^ν A`.
- Stdin and stderr redirects preserve their input grade. `within` and `gather` preserve their body's type. `guard A K R` has `K`'s type and grade: acquisition and release contribute neither.
- A free unit producer can stand as a command by unification, with no runtime conversion. A `let`-fixed `p` producer cannot. Types decide, not spelling: `return ()` and `return $u` with `u : ()` type alike.

## The bind rule

One rule governs local `let`s, top-level definitions, hoisted `!{…}` and a `guard`'s acquisition, by the head of the right-hand side's computation type:

| head | the binder receives |
|---|---|
| function | the block, `U C`: the right-hand side's written prefix runs at the binding and its function-typed tail is suspended |
| `F^w Unit` | the output captured as a `String` |
| `F^p A` | the value `A` |
| free grade `F^ν A` | `ν := p`; the value `A` |
| free computation `β` | `β := F^p α`; the value `α` |

- **The binder's demanded type never selects capture.** Only the right-hand side's head is read, never a later use of the bound name.
- **The choice is made in checking order.** It sees every constraint checked before the binding, including the context and earlier arms of a join, and none after. Checking goes as written, but a call's written blocks come after its other arguments, so a later argument can decide a `let` in one. A constraint that establishes an unconstrained parameter as a command must precede a `let` that would otherwise commit it to `p`. A later clash with that guess cites the binding and the way out: move the constraining use above it, or bind `$f` rather than running it.
- **Nothing else coerces.** Arguments and handler arms unify with their demands; the arms of `if`, `case`, `try` and `?` meet one join, which for `try` and `?` is a returner. A tail command is never captured.
- Neither capture, decode nor suspension has surface syntax, so a session cannot redefine them. Lowering one to a named command would let a handler or binding change what the checker had typed, and reserving names would only forbid the environment from doing so.
- The rule is one syntactic coercion site, at a binding, not an omnidirectional elaboration ([[related/omnidirectional-type-inference|omnidirectional-type-inference]], [[decisions/261206_single-pass-graph-hm|single-pass graph HM]]).

## Capture is exactly the bytes written

- The whole body of `!{…}` is the buffer. An inner `let` and a command `guard` acquisition capture for themselves; every other write goes to the enclosing sink. `let x = !{ echo a; echo b }` binds `"a\nb"`; `let x = !{ let y = echo a; echo b }` binds `"b"` with `y = "a"`.
- Decoding drops one trailing LF or CRLF and requires UTF-8; invalid text fails and points at `from-bytes`.
- A capture that fails to become its value commits nothing: on a halt its buffer is dropped, so `let x = try { return !{ cmd } } { |_| return 'x' }` writes nothing. A capture that overflows its buffer fails rather than bind a prefix.
- **A buffer's total counts the bytes written to its stream, wherever along the way they were lost.** So a nested worker's loss reaches every buffer it is replayed into (`Sink::lose`), and a capture of the replay binds no prefix even where the failure of the `await` ([[invariants/await-is-the-block-run-here|await-is-the-block-run-here]]) was recovered inside it.
- A stand-in handler arm runs whole under its caller's capture; a fresh unit-returning stub for an external captures `""`.
- What a discarded capture reports is in [[design/failure|failure]].

## Blocks run as written

- `map`, `cross` and `par` collect returned values. `fold` and `fold-lines` require the step to return the next accumulator; only the result grade of the fold itself is free. None captures a callback's output.
- `{ |f| echo $f; return () }` lets the command's output through and returns `()`. To collect text, return a capture: `map { |f| return !{echo $f} } [1, 2]`.
- `each` runs either grade, streams its output and **discards the callback's value**; it returns `()`. `audit` accepts either grade and wraps the body's value in its report.
- `filter` requires a returned `Bool` and `sort-list-by` a returned numeric key; a command callback is refused with an argument hint.
- `spawn` keeps the body's grade in the handle and `await` restores it, so `let out = await $h` captures a command worker's output. `watch` has written its lines already, so its handle is pure: `await` gives the block's value, `()` for a command.

## Reading types

A producer prints by its grade.

- `w` prints `Command` and `p` prints `Returns A`.
- A free grade prints `Returns A` when its paired type cannot be `Unit`: a concrete non-unit type, or a variable whose kind excludes it. Otherwise it prints `Returns[ν] A` from the alphabet `ν ξ ο π`. A scheme quantifies only the grades it prints.
- `echo : [String] → Command`; `cd : ∀ν. String → Returns[ν] Unit`; `length : ∀α. [α] → Returns Int`; `{ |x| return $x } : ∀α ν. {α → Returns[ν] α}`; `await : ∀α ν. Handle (Returns[ν] α) → Returns[ν] α`.

## Programs

| program | result |
| --- | --- |
| `let h = hostname`; `let f = { hostname }; let h = f` | captures |
| `let x = if $c { echo a } else { warn b }` | captures |
| `try { mkdir d } { \|e\| warn no }` | one `Command` |
| `within [handlers: [:, curl: { \|a\| return () }]] { let x = curl foo }` | captures `""` |
| `let u = (); if $c { return $u } else { echo a }` | one `Command` |
| `let x = map { \|f\| echo $f } [1, 2]` | refused (T0011): return `!{echo $f}` or end the block with `return ()` to let the output through |
| `let x = try { echo a } { \|e\| return 'none' }` | refused, join hint |
| `let x = if $c { hostname } else { return 'b' }` | refused, join hint |
| `sort-list-by { \|f\| echo $f } $xs` | refused, argument hint |
| `let g = { \|f\| if true { !$f } else { echo a }; let y = !$f; return $y }` | `y` captures: the `if` established `f` as a command first |
| `let g = { \|f\| let y = !$f; if true { !$f } else { echo a } }` | refused, citing `let y`, which committed `f` to `Returns α` |
| `let make = { \|n\| echo a; return { \|m\| return $m } }; let x = make 1 2` | writes `a`, binds `2` |
| `let make = { \|n\| echo a; return { \|m\| echo $m } }; let x = make 1 2` | binds `"a\n2"`: the whole call is a command |

Where a command is wrong for a value, return an explicit capture (`{ return !{…} }`), bind it first, use `passes { … }` for a yes/no answer, or decode the output to the required type.

## Where

`Generator::bind_rhs` decides a binding's mode and records its one guess; `captured_string` wraps a command in `CompKind::Capture` and `Prim::Decode`; `Frame::Capture` restores the previous sink on a halt. Narrated in [[internals/type-inference|type-inference]]; located in [[map/core/typecheck|typecheck]]. Formal rules: `docs/SPEC.md` §§5.3, 18–19; the rule's invariant is [[invariants/only-a-binding-captures|only-a-binding-captures]]. Types in general: [[design/types|types]].
