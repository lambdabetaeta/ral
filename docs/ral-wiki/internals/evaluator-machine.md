---
verified_at_commit: f0f06629
verified_at_date: 2026-12-17
anchors: [Focus, Machine, Stack, Stack::step, Frame, Frame::abandon, Value::close, Value::thunk, Env::restrict, run_phrases, NESTED_MACHINE_LIMIT]
---

# The evaluator: a CEK machine for CBPV

**The evaluator is a CEK machine over checked CBPV: every configuration steps a
computation focus — a term with its environment, a partially supplied native, a
returned value, or an unwinding break — against a continuation stack over
evaluated values, while lexical bindings travel with code and shell effects act
on the caller's live state.**

- The rules below describe checked `Val` / `CompKind` IR, not surface ral
  ([[internals/compilation-ladder|compilation ladder]],
  [[invariants/a-primitive-takes-only-values|IR invariant]]).
- `Machine { focus, stk }` is the configuration. `focus: Settled<Focus>` is
  `Focus::Comp(Arc<Comp>, Env)`, `Focus::Native { entry, supplied }`,
  `Focus::Ret(Value)` or `Err(Break)`. `Stack` is `K` plus the run's `Mooring`;
  `step`, `eval`, `resume_ret`, `unwind` and `call` are its methods, so
  `Machine::run` keeps ownership of every frame across a panic.
- Value representation: [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]].
  Symbol map: [[map/core/evaluator|evaluator]].

## Why a CEK machine

- **Extent is structural.** A binder's scope is the environment a frame carries, never an ambient scope pushed and popped around calls.
- **Tail calls are structural.** β consumes its `Arg` frame and enters the body, so no call frame remains and no boundary must re-absorb an escaping tail call.
- **Force is not a bracket.** Entering a thunk pushes nothing, so a store write in its body (`cd`) persists; `within` and `grant` are the scoped forms and their frames hold the undo.
- **ρ is lexical, the store is not.** ρ is a persistent map captured by restriction ([[invariants/a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]]); grants, handlers, overrides and cwd are the live store, read by policy code and changed only by frames that hold their undo.
- **Depth is counted in frames, before the effect.** Only K grows, so recursion is bounded by the frame count, not the host stack; the cost is that a builtin applying a function nests a machine on the host stack, bounded separately.

## Notation

```text
v ∈ Value ::= () | Bool(b) | Int(n) | Float(r) | String(s) | Bytes(β)
            | List(v⃗) | Map({fᵢ ↦ vᵢ}) | Variant(ℓ, v)
            | Thunk(M, ρ) | Builtin(c, v⃗) | Handle(h)

F ∈ Focus ::= (M, ρ) | Native(c, v⃗) | ret v | raise b
K ::= ε | φ :: K       leftmost frame is the top
b ::= Error(e) | Escape(a)
```

- `v` is an evaluated `Value`; `ρ[x ↦ v]` is persistent extension. `Σ` is the
  fixed `Signature` (prelude, then builtins); lookup is `ρ` then `Σ`. `μ` is
  the run's `Mooring`; `σ` is live `Shell` state: cwd, env overrides, handlers,
  grants, sinks, scopes, workers, audit. Popping a frame does not roll back an
  external effect.
- Write `H ∈ {(λx. M, ρ), Native(c, v⃗)}` for an unsaturated function focus and
  `P ∈ {Try(h), CallSite(p)}` for the two frames that pass `H` through, with
  `σ ◁ P` restoring `CallSite`'s provenance and leaving `σ` unchanged on `Try`.
  Boxing turns a stopped focus into a `Value`:

```text
box(λx. M, ρ)     = Thunk(λx. M, ρ↾occ(λx. M))
box(Native(c, v⃗)) = Builtin(c, v⃗)
box(ret v)        = v
```

- `Stack::step` dispatches every configuration in one loop:

```text
⟨ret v | ε; σ⟩ → finish Ok(v)            ⟨ret v | φ :: K; σ⟩ → resume_ret(φ, v, K; σ)
⟨H | ε; σ⟩ → finish Ok(box(H))           ⟨H | P :: K; σ⟩ → ⟨H | K; σ ◁ P⟩
⟨raise b | ε; σ⟩ → finish Err(b)         ⟨raise b | φ :: K; σ⟩ → unwind(φ, b, K; σ)
```

- `step` pops before `resume_ret`, `resume_to` or `unwind`. A helper failure
  installs `raise b` with stack and shell as they then stand.
- For any frame `φ ∉ {Arg, To, Try, CallSite}`, an unsaturated `H` is
  unreachable on checked IR (the checker enforces producer return shapes on
  every other frame) and unwinds `φ` with `Error(unapplied-function)`.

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
  use) over-approximates the names it mentions; `Value::thunk` and
  `Value::thunk_node` restrict `ρ` to `occ` at formation, and names under a
  thunk resolve `ρ` then `Σ` when it runs. Lists, maps, variants and partial
  builtins hold evaluated `Value`s directly and carry no environment
  ([[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]).
- `Env::EMPTY` is refcount-free; small environments are `ThinArc`. Compiled
  bounds: `Env ≤ 16`, `Value ≤ 48`, `Frame ≤ 128` bytes.
- No sink, cwd, handler stack, worker ownership or lease enters a capture:
  forcing restores bindings, not shell state ([[design/scoping|scoping]]).
- A same-thread block or function runs in the caller's shell, never a copy
  ([[invariants/a-same-thread-body-runs-in-the-callers-shell|same-thread body]]).

## Application and force

**Forcing a thunk enters its body; forcing a builtin enters `Native(c, v⃗)` — or
runs immediately when its arity is zero — so partial application is argument
accumulation on `Focus::Native`.**

```text
⟨return V, ρ | K; σ⟩ → ⟨ret ⟦V⟧_{ρ,Σ} | K; σ⟩

⟨force (thunk M), ρ | K; σ⟩ → ⟨M, ρ | K; σ⟩
⟨force V, ρ | K; σ⟩ → ⟨M, ρc | K; σ⟩                ⟦V⟧_{ρ,Σ} = Thunk(M, ρc)
⟨force V, ρ | K; σ⟩ → ⟨ret u | K; σ′⟩               ⟦V⟧_{ρ,Σ} = Builtin(c, []), arity(c) = 0,
                                                     native(c, [], μ, σ) = (Ok(u), σ′)
⟨force V, ρ | K; σ⟩ → ⟨Native(c, v⃗) | K; σ⟩         ⟦V⟧_{ρ,Σ} = Builtin(c, v⃗), |v⃗| < arity(c)
⟨force V, ρ | K; σ⟩ → ⟨raise Error(cannot-force) | K; σ⟩   otherwise

⟨M · (V₁, …, Vₙ), ρ | K; σ⟩ → ⟨M, ρ | Arg(⟦V₁⟧_{ρ,Σ}) :: … :: Arg(⟦Vₙ⟧_{ρ,Σ}) :: K; σ⟩
⟨λx. M, ρc | Arg(v) :: K; σ⟩ → ⟨M, ρc[x ↦ v] | K; σ⟩                        (β)
⟨Native(c, v⃗) | Arg(w) :: K; σ⟩ → ⟨Native(c, [v⃗, w]) | K; σ⟩               |v⃗| + 1 < arity(c)
⟨Native(c, v⃗) | Arg(w) :: K; σ⟩ → ⟨ret u | K; σ′⟩                          |v⃗| + 1 = arity(c),
                                                                            native(c, [v⃗, w], μ, σ) = (Ok(u), σ′)
⟨ret v | Arg(w) :: K; σ⟩ → ⟨raise Error(not-a-function) | K; σ⟩
```

- `prepare_force_val` enters a literal `thunk M` in the current `ρ` without
  forming a `Value::Thunk`; `prepare_force` validates a closed `Thunk` or
  `Builtin`, and `enter_forced` runs a nullary builtin at once. Neither pushes a
  restoration frame or polls.
- `App` closes arguments in order and pushes them right-to-left, reserving all
  frames at once. Both β and `Native` meeting `Arg` poll after popping the
  argument. A tail call consumes the caller's remaining arguments, so no call
  frame survives. A returned value meeting `Arg` is an error, never an implicit
  force.
- `Stack::call` runs a builtin directly when `|v⃗| + |args| = arity(c)`, without
  pushing `Arg` frames; otherwise it pushes the arguments and enters
  `prepare_force`. Bound heads, handlers, `try`, `guard` and host `apply` share
  it. Builtins run from their captured `Arc<BuiltinEntry>`, never a
  name-dispatched `Σ` row.
- Boundary builtins run saturated with the checker's `Site`; inference expands
  partial boundaries over `Exec`.
- An unsaturated `λ` or `Native` passes through only `Try` and `CallSite`, and
  boxes into `Thunk` or `Builtin` only at `To` or `ε`. Every `Thunk` prints
  `<block>`, a bare `Builtin` prints `<native NAME>`, and a partial `Builtin`
  prints `<native NAME, k of n arguments>`; all carry type name `Block`. A
  partial builtin crosses the child wire as its builtin name and a `Row::List`
  of supplied arguments ([[map/core/transport|transport]]).
- `run_native` may write, fail, escape or apply a callback in a nested machine;
  its break is located at the builtin call.
- A returned thunk is data: the checker inserts no force, so a program applies
  one by binding or forcing it, `let h = M; h V` or `!{M} V`. Every `let` runs
  its RHS.

## Sequencing, choice and recursion

**Only `To` and `Seq` carry a computation with its saved `ρ`; both `if` and
`case` step computation arms directly.**

```text
⟨M to p. N, ρ | K; σ⟩ → ⟨M, ρ | To(p, N, ρ) :: K; σ⟩
⟨F | To(p, N, ρ) :: K; σ⟩ → ⟨N, ρ ⊕ θ | K; σ⟩              F ∈ {ret v} ∪ H, match(p, box(F)) = θ
⟨F | To(p, N, ρ) :: K; σ⟩ → ⟨raise Error(e) | K; σ⟩        F ∈ {ret v} ∪ H, match(p, box(F)) = Error(e)
⟨M ⨟ N, ρ | K; σ⟩ → ⟨M, ρ | Seq(N, ρ) :: K; σ⟩
⟨ret v | Seq(N, ρ) :: K; σ⟩ → ⟨N, ρ | K; σ⟩

⟨if V then M₁ else M₂, ρ | K; σ⟩ → ⟨Mᵢ, ρ | K; σ⟩          ⟦V⟧_{ρ,Σ} = Bool(b), i = 1 if b else 2
⟨case V of {ℓᵢ ⇒ Mᵢ}, ρ | K; σ⟩ → ⟨Mⱼ, ρ | Arg(v) :: K; σ⟩  ⟦V⟧_{ρ,Σ} = Variant(ℓⱼ, v)

G = [(xⱼ, Mⱼ)]    ρ₀ = ρ↾occ(G)    ρG = ρ₀[xⱼ ↦ Thunk(rec G j, ρ₀)]
⟨rec G i, ρ | K; σ⟩ → ⟨Mᵢ, ρG | K; σ⟩                       (polls first)

v⃗ = ⟦V⃗⟧_{ρ,Σ}    δq(v⃗) = Ok(v)    ⟨prim q(V⃗), ρ | K; σ⟩ → ⟨ret v | K; σ⟩
```

- Destructuring collects all bindings before installing any. A list pattern
  without rest needs exact length. A mismatch occurs after `To` is popped: no
  partial binding, no resurrected frame.
- `To` boxes `ret v`, `λ`, or `Native`; `Seq` discards a returned value. On a
  break `Arg` propagates and `To`/`Seq` abandon the rest; only errors through
  written `let`s and sequences gain the abandoned-tail fact, compiler binds do
  not.
- Both `if` and `case` carry `Arc<Comp>` arms: literal block arms unwrap to
  their bodies during elaboration and held values wrap in `Force`. `case` pushes
  `Arg(v)` before entering the chosen arm; a bare tag supplies unit. A malformed
  head or a missing arm is an error.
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
h = ⟦W⟧_{ρ,Σ}    ⟨try V W, ρ | K; σ⟩ → enter_forced(V, ρ, Try(h) :: K; σ)
⟨ret v | Try(h) :: K; σ⟩ → ⟨ret v | K; σ⟩
⟨H | Try(h) :: K; σ⟩ → ⟨H | K; σ⟩
unwind(Try(h), Error(e), K; σ) = call(h, [record(e, σ)], K; σ)
unwind(Try(h), Escape(a), K; σ) = ⟨raise Escape(a) | K; σ⟩
```

- The handler `W` is closed to `h` and the body `V` validated before `Try(h)` is
  pushed: a literal thunk enters `(M, ρ)` directly, a held-variable thunk enters
  `(M, ρc)`, and a builtin enters `Native(c, v⃗)` or runs at once if nullary.
  Because `Try(h)` is popped before `call`, it cannot catch its handler's
  failure; `call` handles literal thunk, held-variable and builtin handlers
  uniformly. `record` is the plain error record
  ([[decisions/261105_the-error-record|the error record]]), which replaces the
  error; a returned block or partial builtin runs later, outside the catch.

**`guard` shields acquisition and installs release before the body's first
poll.** With `o ::= Ok(v) | Err(b)`, `restore(Ok(v)) = ret v`,
`restore(Err(b)) = raise b`, and `shield(σ, μ.grace) = (σs, s₀)` saving the
displaced scope `s₀`:

```text
room(3, K)   poll(σ) = ()   a, k, r = ⟦A⟧_{ρ,Σ}, ⟦V⟧_{ρ,Σ}, ⟦W⟧_{ρ,Σ}
⟨guard A V W, ρ | K; σ⟩ → enter_forced(a, Acquire(k, r, s₀) :: K; σs)

resume_ret(Acquire(k, r, s₀), v, K; σ) = call(k, [v], Guard(r, v) :: K; σ[scope := s₀])
unwind(Acquire(k, r, s₀), b, K; σ)     = ⟨raise b | K; σ[scope := s₀]⟩
resume_ret(Guard(r, u), v, K; σ)       = call(r, [u, exit_case(Ok(v))], Cleanup(Ok(v), s₀) :: K; σs)
unwind(Guard(r, u), b, K; σ)           = call(r, [u, exit_case(Err(b))], Cleanup(Err(b), s₀) :: K; σs)
resume_ret(Cleanup(o, s₀), v, K; σ)    = ⟨restore(o) | K; σ[scope := s₀]⟩
unwind(Cleanup(o, s₀), b′, K; σ)       = ⟨raise b′ | K; σ[scope := s₀]⟩
```

- Entry reserves the deepest need, `Cleanup` plus two `Arg`s; popping `Acquire`
  or `Guard` returns to entry depth, so later pushes cannot fail. Provenance
  frames do not count.
- A pending stop runs no acquisition; a failing acquire runs no release. On
  success, scope restoration and pushing `Guard` have no intervening poll; the
  body's β polls with `Guard` below its argument.
- `exit_case` borrows the saved outcome: `ok` omits the body value, `err` is the
  plain record, `exited` carries the byte, `stopped` the cause. A successful
  release restores the saved outcome; a release error or escape overrides it.
- Acquisition and release share one grace from the strike, so a late acquisition
  can leave release no time. Shielding is cooperative, not protection from
  terminal signals.
- Shields change `scope`, not `cradle`. Stages follow scope; workers follow
  their owner's entry scope; a `gather` opened inside a shield owns masked
  workers ([[internals/cancellation|cancellation]]).

## Capture and shell frames

**Capture returns whole bytes or fails; it exposes no partial prefix.**

```text
s = σ.stdout    β = freshbuf()
⟨capture M, ρ | K; σ⟩ → ⟨M, ρ | Capture(s, β) :: K; σ[stdout := β]⟩
⟨ret v | Capture(s, β) :: K; σ⟩ → ⟨ret Bytes(β) | K; σ[stdout := s]⟩                  β whole
                                → ⟨raise Error(capture-overflow) | K; σ[stdout := s]⟩ otherwise
⟨raise b | Capture(s, β) :: K; σ⟩ → ⟨raise discard(b, total(β)) | K; σ[stdout := s]⟩
```

- Capture ignores the returned value `v`. On a break it drops the bytes;
  `discard` adds their count, saturating, to an error's unwind report and leaves
  escapes unchanged.
- Pumps, process drains and worker output have their own lifetimes
  ([[internals/output-capture-and-detachment|output capture and detachment]]).

**A shell frame owns its undo, not a snapshot of the shell.** Installation
closes inputs, reserves, installs state, pushes the undo, then forces the body.

| Frame | `resume_ret(…, v, …)` after pop | `unwind(…, b, …)` after pop |
| --- | --- | --- |
| `Redirect` | commit; `ret v` | abort; keep `b` |
| `Within`, `Grant`, `Unmask` | undo; `ret v` | undo; keep `b` |
| `Audit` | close trail; `ret report(Ok(v), trail)` | close; `ret report(Err(e), trail)` on error, pass escape |
| `Gather` | restore cradle; `ret exit_brood(Ok(v))` | restore cradle; end brood; keep `b` |
| `CallSite` | restore provenance; `ret v` (also passes `H` through) | locate; restore provenance; keep `b` |

- `Within` restores cwd, overrides and handlers; `Grant` removes its layer by
  position; `Unmask` restores a removed handler
  ([[internals/handler-dispatch|handler dispatch]]). The checker enforces
  producer return shapes on `Redirect`, `Within`, `Grant` and `Unmask`, so none
  needs to pass an unsaturated function through.
- Redirect commit cannot unstream bytes; atomic writes can abort. A commit
  failure is a break on the remaining stack.
- `Gather` owns a `BroodGuard` and the displaced cradle, with the current scope
  as the new cradle's `under`
  ([[invariants/a-worker-ends-with-its-children|worker ownership]]).
- `Exec`, `Pipeline`, `Spawn`, `Tilde`, `Use` and builtin bodies are host
  operations. A `PipeNode` runs in one shell arm; ral stages enter fresh
  machines on threads and external stages are processes
  ([[internals/pipeline-execution|pipeline execution]]).

## Two reductions

### A saved thunk keeps its lexical name

With `ρ₀ = [x ↦ Int(7)]`, `f = Thunk(λy. return x, ρ₀)` and
`ρ₁ = ρ₀[x ↦ Int(99), f ↦ f]`:

```text
⟨(force f) · (1), ρ₁ | ε⟩ → ⟨force f, ρ₁ | Arg(Int(1)) :: ε⟩
→ ⟨λy. return x, ρ₀ | Arg(Int(1)) :: ε⟩ → ⟨return x, ρ₀[y ↦ Int(1)] | ε⟩
→ ⟨ret Int(7) | ε⟩ → finish Ok(Int(7))
```

Caller `x = 99` never replaces captured `x = 7`; a literal
`force (thunk (return x))` enters in `ρ₁` and returns `99`. A `cd` in the thunk
persists unless an enclosing scope owns restoration: a lexical closure is not a
subshell.

### Release overrides the body before a catch

A body fails with `e₁` holding `u`; release fails with `e₂`:

```text
⟨raise Error(e₁) | Guard(r, u) :: Try(h) :: K; σ⟩
→ call(r, [u, exit_case(Err(Error(e₁)))], Cleanup(Err(Error(e₁)), s₀) :: Try(h) :: K; σs)
⇒* ⟨raise Error(e₂) | Cleanup(Err(Error(e₁)), s₀) :: Try(h) :: K; σs′⟩
→ ⟨raise Error(e₂) | Try(h) :: K; σs′[scope := s₀]⟩
→ call(h, [record(e₂, σs′[scope := s₀])], K; σs′[scope := s₀])
```

A successful release restores `e₁`. The handler sees the winning error with
scope restored; an enclosing capture still receives release and handler writes.

## Run boundaries and space

**The top level is a sequence of closed machines, not a growing
continuation.**

- `run_phrases` readmits imported residual data at its solved type, then runs
  each `Phrase::{Define, Run}` as its own machine. A landed `Define` survives a
  later failure; block-local binds do not escape.
- `evaluate(M, ρ)` starts `(M, ρ)` over `ε`. `apply(f, args)` runs `call` first
  and starts a machine unless `call` already answered `ret v` over `ε`. In
  `Machine::run`'s loop, `ret v` finishes at `ε`, an unsaturated `λ` or `Native`
  finishes boxed at `ε`, and `raise b` finishes after every frame unwinds.
- β consumes its `Arg`, and force retains no consumed frame, so tail recursion
  needs bounded stack, not bounded data. Pending binds, cleanup and captures
  retain their work. The [[map/core/prelude|prelude]]'s list combinators run
  here: `each` and `fold` tail-call themselves, and a callback recursing through
  `map` leaves its pending binds on K
  (`recursion_through_map_uses_the_eval_stack`).
- **Every frame is counted against `session.stack_limit` before its effect.**
  `Slot`, from `reserve`, guards every computational push (default 100 000,
  `--recursion-limit`); only `CallSite` frames are exempt. The check precedes
  installing a sink, redirect, grant or handler, so a refused push leaves the
  shell as it stood and the stack unwinds as it stands. Pinned by
  `stack_cap_refuses_and_leaves_stdout_untouched`.
- Cancellation is cooperative at binds, sequences, application, β, native
  application, recursion, guard entry and host poll points. No step promises
  constant work or one poll.
- A callback from `fold-lines`, a host builtin or a hook can nest a machine on
  the host stack, as can fresh phrases from `use` or host-loaded source.
  `Machine::run` checks [[map/core/evaluator|the nesting limit]] before any
  step. The limit is calibrated to a worker's stack
  (`nested_machines_fit_a_worker_stack`). Builtin bodies receive no caller `ρ`,
  and no frame crosses a thread or marshalling boundary.
- A value's depth costs no host stack: [[invariants/value-depth-costs-no-stack|value depth costs no stack]].

**Provenance and panic undo are implementation work the equations erase.**

- Named operations run under `at_site`; `Exec`, `App` and `Force` push a
  `CallSite` that restores provenance on success, break and panic. Adjacent call
  sites coalesce and cost no stack budget
  ([[decisions/261105_the-error-record|the error record]]).
- On a panic `run` abandons frames top-down through `Frame::abandon`, which
  restores sinks, scopes, handlers, grants, cradle and provenance and aborts
  redirects and audits. It does not run guard release code; a panic is a defect,
  not a catchable error.

The rationale is [[design/cbpv|CBPV]]; SPEC §§5, 7, 13 and 17 state the
user-visible contract.
