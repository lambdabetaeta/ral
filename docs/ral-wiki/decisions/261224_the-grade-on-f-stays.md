---
status: active
verified_at_commit: 46a3fa2afa6d706356de3a7ad2abb088aa24933b
verified_at_date: 2026-12-27
anchors: [Grade, bind_rhs, register_producer, unify_producers]
---

# The grade on `F` stays

**A command and a computation that returns `()` both return `()`, yet a `let` binds the text of the one and the `()` of the other. If types are to say which, the two need different types, and the grade on `F` is that difference.**

## Context

The grade says something at one payload only: `F^w A` is a type just when `A` is `()`, and any other payload entails `p` ([[invariants/output-grade-pairs-only-with-unit|output-grade-pairs-only-with-unit]]). So it looks removable. Call every `F ()` a command, and a sort of variable goes from the checker with its side condition. This page says why that fails, and what each other way of doing without the grade gives up. How grades work is [[design/capture|capture]].

### The argument

For a producer `M`, `let x = M; N` has two readings. It *runs* `M` and binds the value returned, or it *captures* `M` and binds, as a `String`, the text written. Ask three things of it:

1. **A command is captured through a name.** `let f = { hostname }; let x = f` binds the host's name.
2. **A value is bound through a name.** `let f = { return () }; let x = f` binds `()`.
3. **The type decides.** The reading is a function of the type at which `M` is bound, and of nothing else.

*Then `f` is run at different types in 1 and in 2.* Suppose both bodies, `hostname` and `return ()`, had the type `C`. A block with a body of type `C` is a value of type `U C`; so is the name bound to it, and running the name has type `C` again. The two right-hand sides `f` then have one type, and by 3 one reading. If they are run, the first `x` is `()`, against 1. If they are captured, the second is `""`, against 2.

- **What it assumes.** That a name has the type of the block it is bound to, and that running it gives back the type of the body: the rules for `U` and for variables. Where blocks are polymorphic, `C` is the instance at the binding. Nothing is assumed of inference, of principal types or of grades.
- **What it leaves open** is where the difference goes: beside the payload, as a grade, or in the payload, as a type that commands alone return. It excludes only one type `F ()` for both.
- **To give up 3** is to decide by the text of `M`, or by a second judgement kept for each name beside its type. The text is `f` in both, so by it 1 and 2 can't both hold. A second judgement must follow a block through parameters, results and data, as its type does; it is then the grade, kept in another place.
- **The bytes and the returned value can't decide.** `{ make; return () }` and `{ make }` write the same bytes and return the same `()`. Nor does silence tell: a command that writes nothing binds `""`. A mark on the returned value could tell, but at run time, and `x` is a `String` in 1 and a `()` in 2 before anything runs.
- **A warning needs the distinction too.** To warn that a `let` swallowed output meant for the screen, something must tell `{ make; return () }` from `{ make }`.

## Decision

- A command is `F^w ()`. `return ()` has a free grade, so it can stand beside a command in a branch, and a `let` fixes a free grade to `p` and binds `()`.
- So a `let` reads a producer `M`, `!{ M }`, and `f` after `let f = { M }` in the same way. The laws below hold as far as the reading goes, wherever the right-hand side isn't typed as a command, and `return V` alone never is. (Other things can still tell two sides apart: a failure's record gives positions and names, and a decoder has one type per unit.) At a command, `let` is a capture followed by `to`, and η is not expected of it.
- **The default has a price of its own.** `let x = return ()` binds `()`, but `let x = if true { return () } else { echo a }` binds `""`: the `if` as a whole is a command. Replacing a conditional by the arm it takes can thus change a binding. Both alternatives below do the same.

## Rejected

The first two were built as complete checkers in front of the same evaluator and compared with the graded one. In the programs, `make` is `{ echo making }` and `timed` is `{ |b| let r = !$b; warn done; return $r }`.

### Every `F ()` is a command

A `let` captures at `F ()` and runs at any other payload. This gives up 2. It needs two further rules:

- *A value written out is bound as it is*; otherwise `let u = ()` would bind `""`.
- *An unknown payload is run, and may not turn out to be `()` later*. With `{ echo hi }` written for `$b`, `timed`'s body returns `"hi"`; with `{ return () }` it should return `()`. The two blocks have one type, so `timed` has to refuse both, where today it takes the second and refuses only the first. Running the block and leaving its payload free would be sound, but `timed { hostname }` would then print the name and return `()`, where the body written out returns the name.

| program | with the grade | without |
| --- | --- | --- |
| `let u = return ()` | `()` | `()` |
| `let u = !{ return () }` | `()` | `""` |
| `let f = { return () }; let u = f` | `()` | `""` |
| `let ok = try { make; return () } { \|_\| return () }` | prints `making`; `ok` is `()` | prints nothing; `ok` is `"making"` |
| `let saved = echo hi > $file` | `()` | `""` |
| `timed { make; return () }` | prints `making`, returns `()` | refused |
| `par { \|u\| echo $u; return () } [a, b] $[2]` | prints both, returns `[(), ()]` | refused; so is `map` |

Three laws of call-by-push-value no longer carry over to programs. A step by any of them can change a binding or have a program refused. Each pair below agrees with the grade and differs without it:

- **`force {M} = M`:** `let u = !{ return () }` binds `""`, `let u = return ()` binds `()`.
- **β for `to`, after that step:** `let u = !{ return () }; echo $[$u == ()]` is refused, a `String` against `()`; with `()` put for `$u`, `echo $[() == ()]` prints `true`. For a written `return V`, β survives by the first rule above.
- **η for `to`:** `if true { !{ return () } } else { return () }` is accepted; with `let x = !{ return () }; return $x` for its first arm it is refused, `Returns String` against `Command`.

It does better in one place: `let list = each { |x| echo $x } $xs` binds the lines, where today they are printed and `list` is `()`.

### The grade as a type

A command is `F Out`, for a constant `Out` of which no program writes a value. A `let` captures at `Out`. A producer of `()` that may stand as a command returns a variable of the kind `{(), Out}`. This keeps 1 to 3 and the laws above. It is the grade under another name, and a coarser one. `F^w ()` becomes `F Out`, `F^p A` becomes `F A`, and `F^ν ()` becomes `F β` for `β` of that kind. A block that is only passed on loses nothing, `{Returns[ν] α} → Returns[ν] α` becoming `{Returns α} → Returns α`. But a result may have a payload that is not yet known and a grade of its own, as those of `return $x`, `$xs[0]` and `M > f` do; there one variable has to say both.

- `let id = { |x| return $x }; if true { id () } else { echo a }` is refused: `id ()` returns `()`, and can't stand as a command. So is `if true { $xs[0] } else { echo a }` for `$xs` a list of `()`.
- `let f = { |t| echo a; !$t > $file }; let x = f { echo b }` silently binds `"a"`. With the grade, the redirect has taken the output away, so `a` is printed and `x` is `()`.
- `let x = await $h`, for a `watch`ed command, binds `""` and not `()`.
- `Out` is not confined to `F`. The report of `{ |b| audit $b }` holds what the block returned, so from a command a program can make a list of type `[Out]`, which is not a list of `()`.

What it buys is a shorter checker.

### Older designs

Only the second had a grade.

| 2026 | how a `let` chose | why it went |
| --- | --- | --- |
| June to August | a final computation typed as writing and returning `()` had its bytes for its value | `()` doesn't say whether the bytes are the result. The checker kept, beside the types, which part of a block wrote last; for a block passed by name it had only whether the block writes at all |
| until September | modes, later payload routes, on `F`: a grade in all but the solving | the order on them, silence below bytes, asked for joins, and unification solves equations. What a branch was typed as hung on what had been solved before it |
| September, not built | a command is `F String`, and the frame that takes the result captures or prints | `{ echo hi }` and `{ return 'hi' }` have one type, but only the first prints when run as a statement. η fails there, and a command no longer joins `()` in `try { rm f } { \|_\| return () }` at the end of a function |
| September | the text of the right-hand side: gives up 3, and 1 with it | `let f = { hostname }; let x = f` printed the name and bound `()` |

The grade replaced the last. Later changes moved captures to bindings alone and settled them in one pass ([[decisions/261206_single-pass-graph-hm|single-pass graph HM]]); they kept the grade.

### What was measured

- **Real programs, type-checked only:** 274 that the graded checker accepts, 111 from this repository and 163 translated from a benchmark of shell scripts. Without the grade 5 are refused, all of them scripts that use `par` for its effects. In the other 269 a `()` is bound in three places, each the unused resource of a `guard { () }`. With `Out` none is refused.
- **The run-time tests of the language**, which do bind `()`: of 123 accepted, 7 are refused without the grade and none with `Out`.
- **Order of checking.** Twelve ways to use a block parameter, taken two and three at a time in every order: 286 sets, 1452 functions. Whether a set is accepted depends on its order in 24 sets with the grade, 90 without, 30 with `Out`; the figures compare the three, and say nothing of how often programs meet the order. With the grade a command clashes with an earlier `let`; without it a `()` does too, as in `{ |f| let y = !$f; if true { !$f } else { return () } }`.
- **Size.** The checker loses about 440 lines net without the grade, and 375 with `Out`.
- **Not measured:** the output of the benchmark scripts, which were not run; how people fare with either; and how often interactive use binds a `()`.

So the case for dropping the grade is that programs seldom bind `()`. The case against is that where they do, `return ()` and a block that does only that mean different things, and output can vanish with nothing said.

## Consequences

The question is worth reopening if one of the premises goes:

- **A bare `let` no longer captures**, and a command's text is taken by a form of its own, as in `let x = hostname | from-line`. Then 1 is not wanted, and one type `F ()` is enough for `let`. `map { |f| echo $f } $xs`, refused today as a command, would then return a list of `()`.
- **A command returns something that nothing else does**, such as a status of a type of its own, and not `()`. Then the payload tells the two apart. `return ()` would no longer stand beside a command in a branch, and what is said above of `Out` where the payload is unknown would have to be answered.

A shorter checker, or a count of how few programs bind `()`, is not new evidence.

## Where

- `Grade` (`core/src/ty.rs`); `register_producer` and `unify_producers` (`core/src/typecheck/unify.rs`); `Generator::bind_rhs` (`core/src/typecheck/generate.rs`) reads the grade at a binding.
- Rules: `docs/SPEC.md` §18.4 and §19.6.
- See also [[design/cbpv|cbpv]], [[related/call-by-push-value|call-by-push-value]], [[related/omnidirectional-type-inference|omnidirectional-type-inference]].
