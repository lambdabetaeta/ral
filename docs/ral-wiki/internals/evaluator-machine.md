---
verified_at_commit: bcb49aa32
verified_at_date: 2027-01-01
anchors: [Machine, Stack::step, Stack::resume, Stack::next_arg, Stack::enter, Elim, Frame, Dynamic, Value::close, run_phrases, NESTED_MACHINE_LIMIT]
---

# The evaluator: a CEK machine for CBPV

**The evaluator is a CEK machine over checked CBPV: a configuration ⟨M, ρ, ψ | K ; S⟩ steps a computation with its environment and its dynamic context against a stack that holds only work that remains.** `ρ` is lexical, `ψ` is what a computation inherits from its caller, and `S` is what a program can change and leave changed ([[design/scoping|which is which]]).

- The rules below describe checked `Val` / `CompKind` IR, not surface ral
  ([[internals/compilation-ladder|compilation ladder]],
  [[invariants/a-primitive-takes-only-values|IR invariant]]).
- `Machine { comp, env, stk }` is the closure and `Stack`, which is `K` and the
  run's `Mooring` `μ`; `ψ` is the register `Shell::dynamic`, and `S` the rest of
  the `Shell`. `step`, `resume`, `next_arg` and `enter` are methods of `Stack`,
  so `Machine::run` keeps ownership of every frame across a panic. No state
  holds a returned value, a break, or a function awaiting arguments.
- Symbol map: [[map/core/evaluator|evaluator]].

## Why a CEK machine

- **Extent is structural.** A binder's scope is the environment a frame carries, and a dynamic scope is the `ψ` a frame keeps; neither is pushed and popped around calls.
- **Tail calls are structural.** β takes its argument and enters the body, so no call frame remains and no boundary must re-absorb an escaping tail call.
- **Force is not a bracket.** Entering a thunk pushes nothing, so a store write in its body (`cd`) persists.
- **Depth is counted in frames, before the effect.** Only `K` grows, so recursion is bounded by the frame count, not the host stack; the cost is that a builtin applying a function nests a machine on the host stack, bounded separately.

## The meaning

A computation takes `ρ`, `ψ`, `S` and a continuation `κ`, whose shape follows from its type, as Levy's stacks do. The world, which all threads share, is left out, and a computation may diverge.

```text
K(F A)    = (A + Break) × S → R          it takes an outcome o, and what S has become; not ψ
K(A → C)  = A × K(C)                     it is an argument, and what takes the rest

⟦return V⟧ ρ ψ S κ          = κ (⟦V⟧ρ, S)
⟦force V⟧ ρ ψ S κ           = ⟦M⟧ ρ' ψ S κ                     if ⟦V⟧ρ = Thunk(M, ρ'): a block captures ρ, never ψ
⟦λx. M⟧ ρ ψ S (v, κ)        = ⟦M⟧ ρ[x ↦ v] ψ S κ
⟦M V⟧ ρ ψ S κ               = ⟦M⟧ ρ ψ S (⟦V⟧ρ, κ)
⟦M to x. N⟧ ρ ψ S κ         = ⟦M⟧ ρ ψ S (λ(o, S'). ⟦N⟧ ρ[x ↦ o] ψ S' κ  if o is a value,  else abort κ (o, S'))

⟦within [env: e] M⟧ ρ ψ S κ = ⟦M⟧ ρ ψ[env ↦ ψ.env, e] S κ
⟦within h M⟧ ρ ψ S κ        = ⟦M⟧ ρ ψ[handlers ↦ ψ.handlers, h] S κ
⟦grant g M⟧ ρ ψ S κ         = ⟦M⟧ ρ ψ[grants ↦ ψ.grants, g] S κ
⟦op V⟧ ρ ψ S κ              = ⟦force arm⟧ ρ ψ[handlers ↦ those outside the one that matched] S (⟦V⟧ρ, κ)

⟦try M u⟧ ρ ψ S κ           = ⟦M⟧ ρ ψ S (λ(o, S'). ⟦force u⟧ ρ ψ S' (e, κ)  if o is an error e,  else κ (o, S'))
⟦within [dir: d] M⟧ ρ ψ S κ = ⟦M⟧ ρ ψ S[cwd ↦ d] (λ(o, S'). κ (o, S'[cwd ↦ S.cwd]))

abort κ (b, S)              = κ (b, S)                         if κ : K(F A)
abort (v, κ) (b, S)         = abort κ (b, S)                   at K(A → C): a break passes the arguments by
```

A call, a redirect, a capture, a shield and a gather change their own parts of `ψ` in the same way. The equations show the change alone: reading the options, walking a directory and opening a file are effects, and come before it. An arm runs where the operation stands, under the grants and the streams of that place, and a `try` between it and the `within` catches its failure.

**The machine is read off these equations**, by making their continuations into data (Reynolds; Danvy). A `λ` on the right is a frame, and holds its free variables: `to` has one, in which `N`, `ρ`, `ψ` and `κ` are free, which is the frame `(to x. N, ρ)^ψ :: κ`; `within h` and `grant g` have none. Three laws follow:

1. **A change of `ψ` has no frame.** `within h M` steps to `M` under the changed `ψ`, over the same `κ`. A form that has work to do at the end (a redirect settles its files, a capture takes its bytes, a `guard` releases, a `gather` joins) has a `λ`, and so a frame, for the work.
2. **It is transparent to the tail.** The last act of `within h M` is the last act of `M`.
3. **It commutes with λ**, since it passes `κ` on, whatever its type. So β keeps the `ψ` in force. This is said of a change already prepared: what reads its options is an effect, and moves past no λ.

Were the grants in `S`, `grant` would need a `λ`, and so a frame, only to put them back.

The stack has two kinds of cell:

```text
κ ::= •  |  (□ v) :: κ  |  φ^ψ :: κ
```

An argument `□ v` is *taken*, by a λ or a native, and saves no `ψ`. A frame `φ^ψ` is *resumed*, by a result or a break, and always under the `ψ` it saved. The type of the control says which can be on top: at `A → C` an argument, at `F A` a frame. So to take an argument, or to deliver an outcome, a transition looks at the control and at the top of `K`, and never beneath it. One question alone is asked of all of `K`: whether a `>` is the last act of a stage.

These equations do not cover workers and pipelines. For one thread the machine agrees with them by its construction; that is not proved.

## Notation

```text
v ∈ Value ::= () | Bool(b) | Int(n) | Float(r) | String(s) | Bytes(β)
            | List(v⃗) | Map({fᵢ ↦ vᵢ}) | Variant(ℓ, v)
            | Thunk(M, ρ) | Builtin(c) | Handle(h)

K ::= ε | φ^ψ :: K | □(v) :: K     leftmost cell is the top
b ::= Error(e) | Escape(a)
o ::= Ok(v) | Err(b)   an outcome
```

- `v` is an evaluated `Value`; `ρ[x ↦ v]` is persistent extension. `Σ` is the
  fixed `Signature` (prelude, then builtins); lookup is `ρ` then `Σ`. In the
  code a cell is an `Elim`: `Arg { value, span }` or `Resume(Arc<Dynamic>, Frame)`.
  Resuming a frame does not roll back an external effect.
- **Delivery is one loop.** A rule that finishes without entering a closure
  yields an outcome, and `Stack::resume` hands it to `K`. A frame's `ψ` goes
  back in the register before its rule runs, which also lets go of the streams
  the body had. Each frame has a `returned` and an `unwound` rule; an argument
  refuses a value and lets a break by:

```text
deliver(o, ε) = finish o
deliver(Ok v, φ^ψ :: K)   = returned(φ, v, K; ψ)
deliver(Err b, φ^ψ :: K)  = unwound(φ, b, K; ψ)
deliver(Ok v, □(w) :: K)  = deliver(Err(not-a-function), K)
deliver(Err b, □(w) :: K) = deliver(Err b, K)
```

- `Stack::step` applies the rule for the closure `M` under `ρ` and `ψ`, then
  `deliver`s an outcome. A frame is popped before its rule runs, and a rule's
  failure is an outcome on the stack as it then stands. An outcome produced by a
  handler, body or release call that finishes at once feeds back into the same
  loop, never into the host stack.
- **A function takes its arguments from the top of `K`.** `λ` and a forced
  builtin call `next_arg`, which has no loop:

```text
next_arg(□(w) :: K) = (w, K)                    ψ stays
next_arg(K)         = fail unapplied-function   otherwise
```

- `unapplied-function` is unreachable on checked IR: the bodies of `to`, `try`
  and the other forms are `F A`, so a function meets only an argument. This is
  also why authority needs no fence: a function never takes an argument from
  outside its `grant`, since the body of a `grant` is a producer.

## Values and environments

**Denoting value syntax executes nothing and reads no ambient shell state.**

```text
⟦x⟧_{ρ,Σ}          = lookup(x, ρ, Σ), or Error(undefined x)
⟦thunk M⟧_{ρ,Σ}    = Thunk(M, ρ↾occ(M))
⟦[V₁, …]⟧_{ρ,Σ}    = List([⟦V₁⟧_{ρ,Σ}, …])
⟦[fᵢ: Vᵢ]⟧_{ρ,Σ}   = Map({fᵢ ↦ ⟦Vᵢ⟧_{ρ,Σ}})
⟦`ℓ V⟧_{ρ,Σ}       = Variant(ℓ, ⟦V⟧_{ρ,Σ})
```

- Scalars denote themselves directly. Because value syntax nesting is bounded by
  the parser, `Value::close` transcribes `⟦V⟧_{ρ,Σ}` by direct recursion into
  evaluated `Value`s.
- Only `Thunk` carries an `Env`. A node's `Occ` (`Occ::of`, computed on first
  use) lists the names it mentions free, in taken branches or not; `Value::thunk` and
  `Value::thunk_node` restrict `ρ` to `occ` at formation, and names under a
  thunk resolve `ρ` then `Σ` when it runs. Lists, maps and variants hold
  evaluated `Value`s directly and carry no environment.
- `Env::EMPTY` allocates nothing; a small environment is one `ThinArc` block.
  Compiled bounds: `Env ≤ 16`, `Value ≤ 32` bytes.
- No sink, cwd, handler stack, worker ownership or lease enters a capture:
  forcing restores bindings, not shell state ([[design/scoping|scoping]]).
- A same-thread block or function runs in the caller's shell, never a copy
  ([[invariants/a-same-thread-body-runs-in-the-callers-shell|same-thread body]]).

## Application and force

**Forcing a thunk enters its body; forcing a builtin runs it once it has its
arity, taking the missing arguments from `K` — so under-application is a function
meeting its arguments, and no value holds a partial application.**

```text
⟨return V, ρ | K⟩ → deliver(Ok ⟦V⟧_{ρ,Σ}, K)

⟨force V, ρ | K⟩ → enter(⟦V⟧_{ρ,Σ}, [], K)

enter(Thunk(M, ρc), v⃗, K) → ⟨M, ρc | □(v₁) :: … :: □(vₙ) :: K⟩
enter(Builtin(c), v⃗, K)   → deliver(native(c, [v⃗, w⃗], μ, ψ), K′)
                              |v⃗| ≤ arity(c), (w⃗, K′) = next_arg^(arity(c) − |v⃗|)(K)
enter(Builtin(c), v⃗, K)   → deliver(Err(arity), K)             |v⃗| > arity(c)
enter(v, v⃗, K)            → deliver(Err(cannot-force), K)      otherwise

⟨M · (V₁, …, Vₙ), ρ | K⟩ → ⟨M, ρ | □(⟦V₁⟧_{ρ,Σ}) :: … :: □(⟦Vₙ⟧_{ρ,Σ}) :: K⟩
⟨λx. M, ρc | □(v) :: K⟩ → ⟨M, ρc[x ↦ v] | K⟩                   (β)
```

- `ψ` is unchanged by all of these, except that a call writes `ψ.site`, if its
  span is shown, before all else.
- `M V⃗` with `M` a `force V` is one call, entering `V` with `V⃗` at the whole
  span; any other head is entered with `V⃗` pushed. A literal `thunk M` enters in
  the current `ρ` without forming a `Value::Thunk`; a nullary builtin runs at once.
- `App` closes arguments in order and pushes them right-to-left, reserving all
  their room at once. A native called by another name takes its arguments
  without room on the stack. A tail call consumes the caller's remaining
  arguments, so no call frame survives. A returned value meeting `□` is an
  error, never an implicit force.
- `enter` is the one entry for bound heads, handlers, `try`, `guard` and host
  `apply`. Builtins run from their captured `Arc<BuiltinEntry>`, never a
  name-dispatched `Σ` row. A host `apply` is `enter` on an empty `K`, so it must
  supply every argument: nothing lies beneath to supply the rest.
- A native is placed at the span of the argument that saturates it, or at the
  call's when it takes none. Boundary builtins run saturated with the checker's
  `Site`; inference expands partial boundaries over `Exec`.
- A `Thunk` and a `Builtin` both print `<block>` and carry type name `Block`. A builtin is marshalled as its name alone
  ([[map/core/transport|transport]]).
- A native may write, fail, escape or apply a callback in a nested machine.
- A returned thunk is data, which no rule forces: where a call's arguments go on
  into one, the checker has written `M to h. (force h) V`. `M to x. N`
  requires `M : F A`: the checker suspends a function-typed right-hand side as
  syntax, so `let inc = add $[1]` binds a thunk of `add $[1]`
  ([[internals/type-inference|type-inference]]).

## Sequencing, choice and recursion

**Only `To` and `Seq` carry a computation with its saved `ρ`; both `if` and
`case` step computation arms directly.**

```text
⟨M to p. N, ρ, ψ | K⟩ → ⟨M, ρ, ψ | To(p, N, ρ)^ψ :: K⟩
returned(To(p, N, ρ), v, K; ψ) → ⟨N, ρ ⊕ θ, ψ | K⟩          match(p, v) = θ
returned(To(p, N, ρ), v, K; ψ) → deliver(Err(Error(e)), K)    match(p, v) = Error(e)
⟨M ⨟ N, ρ, ψ | K⟩ → ⟨M, ρ, ψ | Seq(N, ρ)^ψ :: K⟩
returned(Seq(N, ρ), v, K; ψ) → ⟨N, ρ, ψ | K⟩

⟨if V then M₁ else M₂, ρ | K⟩ → ⟨Mᵢ, ρ | K⟩          ⟦V⟧_{ρ,Σ} = Bool(b), i = 1 if b else 2
⟨case V of {ℓᵢ ⇒ Mᵢ}, ρ | K⟩ → ⟨Mⱼ, ρ | □(v) :: K⟩  ⟦V⟧_{ρ,Σ} = Variant(ℓⱼ, v)
⟨case V of {ℓᵢ ⇒ Mᵢ; _ ⇒ N}, ρ | K⟩ → ⟨N, ρ | □(w) :: K⟩  w = ⟦V⟧_{ρ,Σ} = Variant(ℓ, v), ℓ ∉ {ℓᵢ}

G = [(xⱼ, Mⱼ)]    ρ₀ = ρ↾occ(G)    ρG = ρ₀[xⱼ ↦ Thunk(rec G j, ρ₀)]
⟨rec G i, ρ | K⟩ → ⟨Mᵢ, ρG | K⟩

v⃗ = ⟦V⃗⟧_{ρ,Σ}    δq(v⃗) = Ok(v)    ⟨prim q(V⃗), ρ | K⟩ → deliver(Ok v, K)
```

- Destructuring collects all bindings before installing any. A list pattern
  without rest needs exact length. A mismatch occurs after `To` is popped: no
  partial binding, no resurrected frame.
- `To` binds the returned value and `Seq` discards it. On a break `To`/`Seq`
  abandon the rest; only errors through written `let`s and sequences gain the
  abandoned-tail fact, compiler binds do not.
- Both `if` and `case` carry `Arc<Comp>` arms: literal block arms unwrap to
  their bodies during elaboration and held values wrap in `Force`. `case` pushes
  `□(v)` before entering the chosen arm; a bare tag supplies unit. A last arm
  `_:` is entered when no arm carries the tag, with the variant itself. A
  malformed head or a missing arm is an error.
- Recursive siblings share `G` and `ρ₀`; no environment is cyclic. Force
  reinstalls the group.
- `δq` is value-only: arithmetic, indexing, rendering, decoding, assembly. It
  may fail or cost O(data) and runs no operand computation. `Decode` drops its
  environment before taking the bytes, removes one trailing LF or CRLF and
  checks UTF-8 strictly.

## Failure, recovery and cleanup

**Errors and escapes share unwinding; only errors are caught by `Try`.**
Neither is an IR constructor.

```text
h = ⟦W⟧_{ρ,Σ}    ⟨try V W, ρ, ψ | K⟩ → enter(⟦V⟧_{ρ,Σ}, [], Try(h)^ψ :: K)
returned(Try(h), v, K; ψ)          = deliver(Ok v, K)
unwound(Try(h), Error(e), K; ψ)    = enter(h, [record(e)], K)
unwound(Try(h), Escape(a), K; ψ)   = deliver(Err(Escape(a)), K)

⟨exits N V W, ρ, ψ | K⟩ → enter(⟦V⟧_{ρ,Σ}, [], Exits(⟦N⟧_{ρ,Σ}, h)^ψ :: K)
unwound(Exits(ns, h), Error(e), K; ψ) = enter(h, [n], K)          if status(e) = n ∈ ns
unwound(Exits(ns, h), s, K; ψ)        = deliver(Err(s), K)        otherwise
```

- `exits` is `Frame::Try` with `codes`, read before the body starts, and returns
  a value as `Try(h)` does. An error that it does not catch is passed as it is,
  never made a record and raised again.

- The handler `W` is closed to `h` and the body `V` resolved before `Try(h)` is
  pushed, and a literal thunk enters `(M, ρ)` directly. Body and handler are
  producers, so no λ and no builtin takes an argument from beneath `Try(h)`.
  Because `Try(h)` is popped before the handler is entered, it cannot catch its
  handler's failure. `record` is the plain error record, which replaces the
  error; a returned block runs later, outside the catch.

**`guard` shields acquisition and installs release before the body's first
poll.** With `ψs` the `ψ` whose `scope` is `ψ.scope.shielded(μ.grace)`:

```text
room(3, K)   poll() = ()   a, k, r = ⟦A⟧_{ρ,Σ}, ⟦V⟧_{ρ,Σ}, ⟦W⟧_{ρ,Σ}
⟨guard A V W, ρ, ψ | K⟩ → enter(a, [], Acquire(k, r)^ψ :: K)            under ψs

returned(Acquire(k, r), v, K; ψ) = enter(k, [v], Guard(r, v)^ψ :: K)
unwound(Acquire(k, r), b, K; ψ)  = deliver(Err(b), K)
returned(Guard(r, u), v, K; ψ)   = enter(r, [u, exit_case(Ok(v))], Cleanup(Ok(v))^ψ :: K)     under ψs
unwound(Guard(r, u), b, K; ψ)    = enter(r, [u, exit_case(Err(b))], Cleanup(Err(b))^ψ :: K)   under ψs
returned(Cleanup(o), v, K; ψ)    = deliver(o, K)
unwound(Cleanup(o), b′, K; ψ)    = deliver(Err(b′), K)
```

- Entry reserves the deepest need, `Cleanup` plus two arguments; popping
  `Acquire` or `Guard` returns to entry depth, so later pushes cannot fail.
- A pending stop runs no acquisition; a failing acquire runs no release. Resuming
  `Acquire` and pushing `Guard` have no intervening poll; the body's first poll
  finds `Guard` on `K`.
- `exit_case` borrows the saved outcome: `ok` omits the body value, `err` is the
  plain record, `exited` carries the byte, `stopped` the cause. A successful
  release restores the saved outcome; a release error or escape overrides it.
- Acquisition and release share one grace from the strike, so a late acquisition
  can leave release no time. Shielding is cooperative, not protection from
  terminal signals.
- A shield narrows `ψ.scope` and leaves `ψ.workers`. Stages follow `scope`;
  workers follow their parent's entry scope. A `gather` entered inside a shield
  puts its workers inside that shield ([[internals/cancellation|cancellation]]).

## Capture and scoped frames

**Capture returns whole bytes or fails; it exposes no partial prefix.**

```text
β = freshbuf()
⟨capture M, ρ, ψ | K⟩ → ⟨M, ρ, ψ[stdout ↦ β] | Capture(β)^ψ :: K⟩
returned(Capture(β), v, K; ψ) = deliver(Ok(Bytes(β)), K)                      β whole
                              = deliver(Err(Error(capture-overflow)), K)       otherwise
unwound(Capture(β), b, K; ψ)  = deliver(Err(discard(b, total(β))), K)
```

- Capture ignores the returned value `v`. On a break it drops the bytes;
  `discard` adds their count, saturating, to an error's unwind report and leaves
  escapes unchanged.
- Pumps, process drains and worker output have their own lifetimes
  ([[internals/output-capture-and-detachment|output capture and detachment]]).

**A rule prepares, pushes, then changes `ψ`.** What prepares returns the change
and does not make it.

| Rule | |
| --- | --- |
| `within` | reads its options; with a `dir:` pushes `Dir(cwd)` and sets the cwd; lays `env:` and the handlers on `ψ` |
| `grant` | reads its options and computes the layer; lays it on `ψ.grants`; reports the deputy prefixes |
| an arm | `ψ.handlers` become those outside the one that matched ([[internals/handler-dispatch|handler dispatch]]) |
| a redirect | opens its targets; pushes `Redirect(writes)`; lays the streams on `ψ` |
| a capture | pushes `Capture(buffer)`; sets `ψ.io.stdout` |
| `guard`, `gather` | push `Acquire`, `Cleanup` or `Gather`; then set `ψ.scope` or `ψ.workers` |

- The frames are `To`, `Seq`, `Capture`, `Redirect`, `Try`, `Acquire`, `Guard`,
  `Cleanup`, `Dir`, `Audit` and `Gather`. `Dir` puts the cwd back; `Audit`
  closes its trail and, on a value or error, reports; `Gather` joins, or on a
  break cancels and drains
  ([[invariants/a-worker-ends-with-its-children|worker ownership]]).
- What a redirect streamed stays; a staged write can be dropped. One that
  cannot land is a break on the remaining stack. `evaluate` gives the stack of a
  stage, and no other, a place (`held`) for what the stage's last act staged;
  `Stack::left` is that place while all left on `K` is `seq (return V)` and
  `Dir`, which cannot fail or see the file
  ([[invariants/a-redirect-replaces-only-if-all-ended-well|whose decision a `>` is]]).
- `Exec`, `Pipeline`, `Spawn`, `Abbrev`, `Use` and builtin bodies are host
  operations. The `Pipeline` arm calls `pipeline::run`; ral stages enter
  fresh machines on threads and direct external stages are processes
  ([[internals/pipeline-execution|pipeline execution]]). A worker or a stage is
  given a `Dynamic` made whole, with its own `Control`, never a clone of its
  parent's that it then edits: a saved pipe end would keep the next stage waiting.

## Run boundaries and space

**The top level is a sequence of closed machines, not a growing
continuation.**

- `run_phrases` readmits imported residual data at its solved type, then runs
  each `Phrase::{Define, Run}` as its own machine. A landed `Define` survives a
  later failure; block-local binds do not escape.
- `evaluate(M, ρ)` starts ⟨M, ρ | ε⟩. `apply(f, args)` is `enter` on a fresh
  `ε` and starts a machine unless `enter` already answered; a host supplies
  every argument. In `Machine::run`'s loop, `step` yields the next closure, or
  the answer once delivery reaches `ε`: `Ok v` after a value, `Err b` after
  every frame unwinds.
- β consumes its `□`, and force retains no consumed frame, so tail recursion
  needs bounded stack, not bounded data; neither does a loop through
  `within [env: …]`, which pushes nothing. Pending binds, cleanup and captures
  retain their work. The [[map/core/prelude|prelude]]'s list combinators run
  here: `each` and `fold` tail-call themselves, and a callback recursing through
  `map` leaves its pending binds on `K`
  (`recursion_through_map_uses_the_eval_stack`).
- **Three things are bounded apart, each before its effect.** The stack is held
  to `session.stack_limit` (default 100 000, `--recursion-limit`), and the
  handlers and the grant layers each to their length as the machine began plus
  that limit. A rule asks for the room of its frames and arguments before the
  effect that they answer for: three for `guard`, before it acquires; for an arm
  with a redirect, the redirect and the arguments, before a file is opened; for a
  handler or a layer, its own list, before it is laid. Pinned by
  `stack_cap_refuses_and_leaves_stdout_untouched` and
  `a_call_with_no_room_for_its_frames_leaves_its_redirect_unopened`.
- **The loop polls once before each computation** (`Stack::eval`), whatever its
  form; a λ only binds, and its body polls. `BuiltinEntry::run` polls once more before a
  builtin's body, which a frame or a host may enter with no computation before
  it, and which a redirect that waited to open precedes. So no rule, and no
  redirect, acts under a stop that was in force before it
  (`a_cancelled_run_leaves_a_redirects_file_alone`). No step promises constant
  work.
- **Errors and stops are located where they are born.** `settle`, through which
  every rule's result passes, calls `locate` with `ψ.site` on a break, which
  leaves one that has a place alone. Most rules need their name and span only for
  an error; what observes something sets `ψ.site` for its own extent with
  `Shell::at_site`: `Use`, `Pipeline`, `Spawn`, a redirect as it opens, `Within`
  as it prepares, and `Grant` as it prepares and reports.
- Rust code changes the control for a body with `Shell::with_control`, which
  cannot touch a grant. A push of a frame is an `Arc` clone, the first write under
  it copies the `Dynamic`, and a `GrantStack` is persistent, so recursion under a
  `grant` shares all that lies beneath.
- A callback from `fold-lines`, a host builtin or a hook can nest a machine on
  the host stack, as can fresh phrases from `use` or host-loaded source.
  `Machine::run` checks [[map/core/evaluator|the nesting limit]] before any
  step. The limit is calibrated to a worker's stack
  (`nested_machines_fit_a_worker_stack`). Builtin bodies receive no caller `ρ`,
  and no frame crosses a thread or marshalling boundary.
- A value's depth costs no host stack: [[invariants/value-depth-costs-no-stack|value depth costs no stack]].
- A panic unwinds nothing frame by frame: [[invariants/a-loan-restores-on-unwind|what it puts back]].

## Rejected

- **`ψ` as an argument of every native.** Natives read it through `&Shell`; passing it would touch every builtin of three programs to say the same.
- **A single checkpoint for a panic**, in the run or in the base. Some go on with a shell without passing either: a worker flushes its streams, a native may call `Shell::run`, and a host may catch a panic around `with_layer`, `with_capture` or `apply`.

The rationale is [[design/cbpv|CBPV]]; SPEC §§5, 9, 13 and 20 state the
user-visible contract.
