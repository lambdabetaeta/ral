---
verified_at_commit: f3451e433
verified_at_date: 2026-12-25
anchors: [Machine, Stack, Stack::step, Stack::resume, Stack::next_arg, Stack::enter, Frame, Frame::abandon, Value::close, Env::restrict, run_phrases, NESTED_MACHINE_LIMIT]
---

# The evaluator: a CEK machine for CBPV

**The evaluator is a CEK machine over checked CBPV: a configuration ⟨M, ρ | K⟩
steps a computation with its environment against a continuation stack over
evaluated values, a returned value or a failure is delivered to K at once, and
shell effects act on the caller's live state.**

- The rules below describe checked `Val` / `CompKind` IR, not surface ral
  ([[internals/compilation-ladder|compilation ladder]],
  [[invariants/a-primitive-takes-only-values|IR invariant]]).
- `Machine { comp, env, stk }` is the configuration. `Stack` is `K` plus the
  run's `Mooring`; `step`, `resume`, `next_arg` and `enter` are its methods, so
  `Machine::run` keeps ownership of every frame across a panic. No state holds a
  returned value, a break, or a function awaiting arguments.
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
            | Thunk(M, ρ) | Builtin(c) | Handle(h)

K ::= ε | φ :: K       leftmost frame is the top
b ::= Error(e) | Escape(a)
o ::= Ok(v) | Err(b)   an outcome
```

- `v` is an evaluated `Value`; `ρ[x ↦ v]` is persistent extension. `Σ` is the
  fixed `Signature` (prelude, then builtins); lookup is `ρ` then `Σ`. `μ` is
  the run's `Mooring`; `σ` is live `Shell` state: cwd, env overrides, handlers,
  grants, sinks, scopes, workers, audit. Popping a frame does not roll back an
  external effect.
- **Delivery is one loop.** A rule that finishes without entering a closure
  yields an outcome, and `Stack::resume` hands it to K. Each frame has two rules,
  `returned(φ, v, K; σ)` and `unwound(φ, b, K; σ)`, and each yields another
  outcome for the rest of K or a closure to enter:

```text
deliver(o, ε; σ) = finish o
deliver(Ok v, φ :: K; σ)  = returned(φ, v, K; σ)
deliver(Err b, φ :: K; σ) = unwound(φ, b, K; σ)
```

- `Stack::step` applies the rule for the closure `M` under `ρ`, then `deliver`s an
  outcome. A frame is popped before its rule runs, and a rule's failure is an
  outcome on the stack as it then stands. An outcome produced by a handler, body
  or release call that finishes at once feeds back into the same loop, never
  into the host stack.
- **A function takes its arguments from K.** `λ` and a forced builtin call
  `next_arg`, which crosses only provenance, `try` and `exits` frames:

```text
next_arg(CallSite(p) :: K; σ) = next_arg(K; σ ◁ p)       σ ◁ p restores provenance
next_arg(Try(h) :: K; σ)      = next_arg(K; σ)       and so for Exits(ns, h)
next_arg(Arg(w) :: K; σ)      = (w, K; σ)
next_arg(K; σ)                = fail unapplied-function   otherwise (To, any other frame, ε)
```

- `unapplied-function` is unreachable on checked IR: `M to x. N` requires
  `M : F A`, so a function meets only an argument frame. A refusal is delivered
  to K as it stands, so the frame in the way unwinds.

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
  thunk resolve `ρ` then `Σ` when it runs. Lists, maps and variants hold
  evaluated `Value`s directly and carry no environment
  ([[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]).
- `Env::EMPTY` is refcount-free; small environments are `ThinArc`. Compiled
  bounds: `Env ≤ 16`, `Value ≤ 48`, `Frame ≤ 128` bytes.
- No sink, cwd, handler stack, worker ownership or lease enters a capture:
  forcing restores bindings, not shell state ([[design/scoping|scoping]]).
- A same-thread block or function runs in the caller's shell, never a copy
  ([[invariants/a-same-thread-body-runs-in-the-callers-shell|same-thread body]]).

## Application and force

**Forcing a thunk enters its body; forcing a builtin runs it once it has its
arity, taking the missing arguments from K — so under-application is a function
meeting its arguments, and no value holds a partial application.**

```text
⟨return V, ρ | K; σ⟩ → deliver(Ok ⟦V⟧_{ρ,Σ}, K; σ)

⟨force V, ρ | K; σ⟩ → enter(⟦V⟧_{ρ,Σ}, [], K; σ)

enter(Thunk(M, ρc), v⃗, K; σ) → ⟨M, ρc | Arg(v₁) :: … :: Arg(vₙ) :: K; σ⟩
enter(Builtin(c), v⃗, K; σ)   → deliver(native(c, [v⃗, w⃗], μ, σ′), K′; σ′)
                                 |v⃗| ≤ arity(c), (w⃗, K′; σ′) = next_arg^(arity(c) − |v⃗|)(K; σ)
enter(Builtin(c), v⃗, K; σ)   → deliver(Err(arity), K; σ)             |v⃗| > arity(c)
enter(v, v⃗, K; σ)            → deliver(Err(cannot-force), K; σ)      otherwise

⟨M · (V₁, …, Vₙ), ρ | K; σ⟩ → ⟨M, ρ | Arg(⟦V₁⟧_{ρ,Σ}) :: … :: Arg(⟦Vₙ⟧_{ρ,Σ}) :: K; σ⟩
⟨λx. M, ρc | K; σ⟩ → ⟨M, ρc[x ↦ v] | K′; σ′⟩         (v, K′; σ′) = next_arg(K; σ)   (β)
returned(Arg(w), v, K; σ) → deliver(Err(not-a-function), K; σ)
```

- A literal `thunk M` enters in the current `ρ` without forming a
  `Value::Thunk`; a nullary builtin runs at once.
- `App` closes arguments in order and pushes them right-to-left, reserving all
  frames at once. `enter` on a closure pushes its arguments under one
  reservation. A tail call
  consumes the caller's remaining arguments, so no call frame survives. A
  returned value meeting `Arg` is an error, never an implicit force.
- `enter` is the one entry for bound heads, handlers, `try`, `guard` and host
  `apply`. Builtins run from their captured `Arc<BuiltinEntry>`, never a
  name-dispatched `Σ` row. A host `apply` is `enter` on an empty K, so it must
  supply every argument: nothing lies beneath to supply the rest.
- **No rule pops a frame inside its `at_site` bracket.** A rule closes, checks,
  installs and pushes there; `enter` and `resume` run after it returns, so no
  bracket consumes K. A native runs in its own frame (`BuiltinEntry::framed`),
  at the span of the last argument it takes from K, or at the call's when it takes
  none.
- Boundary builtins run saturated with the checker's `Site`; inference expands
  partial boundaries over `Exec`.
- A `Thunk` and a `Builtin` both print `<block>` and carry type name `Block`. A builtin crosses the child wire as its name alone
  ([[map/core/transport|transport]]).
- `run_native` may write, fail, escape or apply a callback in a nested machine;
  its break is located at the builtin call.
- A returned thunk is data, which no rule forces: where a call's arguments go on
  into one, the checker has written `M to h. (force h) V`. `M to x. N`
  requires `M : F A`: the checker suspends a function-typed right-hand side as
  syntax, so `let inc = add $[1]` binds a thunk of `add $[1]`
  ([[internals/type-inference|type-inference]]).

## Sequencing, choice and recursion

**Only `To` and `Seq` carry a computation with its saved `ρ`; both `if` and
`case` step computation arms directly.**

```text
⟨M to p. N, ρ | K; σ⟩ → ⟨M, ρ | To(p, N, ρ) :: K; σ⟩
returned(To(p, N, ρ), v, K; σ) → ⟨N, ρ ⊕ θ | K; σ⟩             match(p, v) = θ
returned(To(p, N, ρ), v, K; σ) → deliver(Err(Error(e)), K; σ)  match(p, v) = Error(e)
⟨M ⨟ N, ρ | K; σ⟩ → ⟨M, ρ | Seq(N, ρ) :: K; σ⟩
returned(Seq(N, ρ), v, K; σ) → ⟨N, ρ | K; σ⟩

⟨if V then M₁ else M₂, ρ | K; σ⟩ → ⟨Mᵢ, ρ | K; σ⟩          ⟦V⟧_{ρ,Σ} = Bool(b), i = 1 if b else 2
⟨case V of {ℓᵢ ⇒ Mᵢ}, ρ | K; σ⟩ → ⟨Mⱼ, ρ | Arg(v) :: K; σ⟩  ⟦V⟧_{ρ,Σ} = Variant(ℓⱼ, v)
⟨case V of {ℓᵢ ⇒ Mᵢ; _ ⇒ N}, ρ | K; σ⟩ → ⟨N, ρ | Arg(w) :: K; σ⟩  w = ⟦V⟧_{ρ,Σ} = Variant(ℓ, v), ℓ ∉ {ℓᵢ}

G = [(xⱼ, Mⱼ)]    ρ₀ = ρ↾occ(G)    ρG = ρ₀[xⱼ ↦ Thunk(rec G j, ρ₀)]
⟨rec G i, ρ | K; σ⟩ → ⟨Mᵢ, ρG | K; σ⟩

v⃗ = ⟦V⃗⟧_{ρ,Σ}    δq(v⃗) = Ok(v)    ⟨prim q(V⃗), ρ | K; σ⟩ → deliver(Ok v, K; σ)
```

- Destructuring collects all bindings before installing any. A list pattern
  without rest needs exact length. A mismatch occurs after `To` is popped: no
  partial binding, no resurrected frame.
- `To` binds the returned value and `Seq` discards it. On a break `Arg`
  propagates and `To`/`Seq` abandon the rest; only errors through written `let`s
  and sequences gain the abandoned-tail fact, compiler binds do not.
- Both `if` and `case` carry `Arc<Comp>` arms: literal block arms unwrap to
  their bodies during elaboration and held values wrap in `Force`. `case` pushes
  `Arg(v)` before entering the chosen arm; a bare tag supplies unit. A last arm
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
h = ⟦W⟧_{ρ,Σ}    ⟨try V W, ρ | K; σ⟩ → enter(⟦V⟧_{ρ,Σ}, [], Try(h) :: K; σ)
returned(Try(h), v, K; σ)          = deliver(Ok v, K; σ)
unwound(Try(h), Error(e), K; σ)    = enter(h, [record(e, σ)], K; σ)
unwound(Try(h), Escape(a), K; σ)   = deliver(Err(Escape(a)), K; σ)

⟨exits N V W, ρ | K; σ⟩ → enter(⟦V⟧_{ρ,Σ}, [], Exits(⟦N⟧_{ρ,Σ}, h) :: K; σ)
unwound(Exits(ns, h), Error(e), K; σ) = enter(h, [n], K; σ)          if status(e) = n ∈ ns
unwound(Exits(ns, h), s, K; σ)        = deliver(Err(s), K; σ)        otherwise
```

- `exits` is `Frame::Try` with `codes`, read before the body starts, and returns
  a value as `Try(h)` does. An error that it does not catch is passed as it is,
  never made a record and raised again.

- The handler `W` is closed to `h` and the body `V` resolved before `Try(h)` is
  pushed: a literal thunk enters `(M, ρ)` directly, and a builtin short of
  arguments takes them from K across `Try(h)`. Because `Try(h)` is popped before
  the handler is entered, it cannot catch its handler's failure; a native
  crossing an inner `Try` meets the outer handler. `record` is the plain error
  record ([[decisions/261105_the-error-record|the error record]]), which
  replaces the error; a returned block runs later, outside the catch.

**`guard` shields acquisition and installs release before the body's first
poll.** With `shield(σ, μ.grace) = (σs, s₀)` saving the displaced scope `s₀`:

```text
room(3, K)   poll(σ) = ()   a, k, r = ⟦A⟧_{ρ,Σ}, ⟦V⟧_{ρ,Σ}, ⟦W⟧_{ρ,Σ}
⟨guard A V W, ρ | K; σ⟩ → enter(a, [], Acquire(k, r, s₀) :: K; σs)

returned(Acquire(k, r, s₀), v, K; σ) = enter(k, [v], Guard(r, v) :: K; σ[scope := s₀])
unwound(Acquire(k, r, s₀), b, K; σ)  = deliver(Err(b), K; σ[scope := s₀])
returned(Guard(r, u), v, K; σ)       = enter(r, [u, exit_case(Ok(v))], Cleanup(Ok(v), s₀) :: K; σs)
unwound(Guard(r, u), b, K; σ)        = enter(r, [u, exit_case(Err(b))], Cleanup(Err(b), s₀) :: K; σs)
returned(Cleanup(o, s₀), v, K; σ)    = deliver(o, K; σ[scope := s₀])
unwound(Cleanup(o, s₀), b′, K; σ)    = deliver(Err(b′), K; σ[scope := s₀])
```

- Entry reserves the deepest need, `Cleanup` plus two `Arg`s; popping `Acquire`
  or `Guard` returns to entry depth, so later pushes cannot fail. Provenance
  frames do not count.
- A pending stop runs no acquisition; a failing acquire runs no release. On
  success, scope restoration and pushing `Guard` have no intervening poll; the
  body's first poll finds `Guard` on K.
- `exit_case` borrows the saved outcome: `ok` omits the body value, `err` is the
  plain record, `exited` carries the byte, `stopped` the cause. A successful
  release restores the saved outcome; a release error or escape overrides it.
- Acquisition and release share one grace from the strike, so a late acquisition
  can leave release no time. Shielding is cooperative, not protection from
  terminal signals.
- Shields change `scope` without changing `worker_parent`. Stages follow
  `scope`; workers follow their parent's entry scope. A `gather` entered
  inside a shield puts its workers inside that shield ([[internals/cancellation|cancellation]]).

## Capture and shell frames

**Capture returns whole bytes or fails; it exposes no partial prefix.**

```text
s = σ.stdout    β = freshbuf()
⟨capture M, ρ | K; σ⟩ → ⟨M, ρ | Capture(s, β) :: K; σ[stdout := β]⟩
returned(Capture(s, β), v, K; σ) = deliver(Ok(Bytes(β)), K; σ[stdout := s])               β whole
                                 = deliver(Err(Error(capture-overflow)), K; σ[stdout := s])  otherwise
unwound(Capture(s, β), b, K; σ)  = deliver(Err(discard(b, total(β))), K; σ[stdout := s])
```

- Capture ignores the returned value `v`. On a break it drops the bytes;
  `discard` adds their count, saturating, to an error's unwind report and leaves
  escapes unchanged.
- Pumps, process drains and worker output have their own lifetimes
  ([[internals/output-capture-and-detachment|output capture and detachment]]).

**A shell frame owns its undo, not a snapshot of the shell.** Installation
closes inputs, reserves, installs state, pushes the undo, then forces the body.

| Frame | `returned(…, v, …)` | `unwound(…, b, …)` |
| --- | --- | --- |
| `Redirect` | commit; deliver `v` | abort; keep `b` |
| `Within`, `Grant`, `Unmask` | undo; deliver `v` | undo; keep `b` |
| `Audit` | close trail; deliver `report(Ok(v), trail)` | close; deliver `report(Err(e), trail)` on error, pass escape |
| `Gather` | restore worker parent; deliver `exit_worker_group(Ok(v))` | restore worker parent; cancel and drain the group; keep `b` |
| `CallSite` | restore provenance; deliver `v` | locate; restore provenance; keep `b` |

- `Within` restores cwd, overrides and handlers; `Grant` removes its layer by
  position; `Unmask` restores the handler suffix hidden by dispatch
  ([[internals/handler-dispatch|handler dispatch]]). On return and unwind these
  three frames delegate to `Frame::abandon`, as panic cleanup does. `Redirect`,
  `Within`, `Grant` and `Unmask` expect producer computations, not functions.
- Redirect commit cannot unstream bytes; atomic writes can abort. A commit
  failure is a break on the remaining stack.
- `Gather` holds a `WorkerGroupGuard` and the displaced `WorkerParent`.
  Its new worker parent uses the current scope at entry
  ([[invariants/a-worker-ends-with-its-children|worker ownership]]).
- `Exec`, `Pipeline`, `Spawn`, `Abbrev`, `Use` and builtin bodies are host
  operations. The `Pipeline` arm calls `pipeline::run`; ral stages enter
  fresh machines on threads and direct external stages are processes
  ([[internals/pipeline-execution|pipeline execution]]).

## Two reductions

### A saved thunk keeps its lexical name

With `ρ₀ = [x ↦ Int(7)]`, `f = Thunk(λy. return x, ρ₀)` and
`ρ₁ = ρ₀[x ↦ Int(99), f ↦ f]`:

```text
⟨(force f) · (1), ρ₁ | ε⟩ → ⟨force f, ρ₁ | Arg(Int(1)) :: ε⟩
→ ⟨λy. return x, ρ₀ | Arg(Int(1)) :: ε⟩ → ⟨return x, ρ₀[y ↦ Int(1)] | ε⟩
→ deliver(Ok(Int(7)), ε) = finish Ok(Int(7))
```

Caller `x = 99` never replaces captured `x = 7`; a literal
`force (thunk (return x))` enters in `ρ₁` and returns `99`. A `cd` in the thunk
persists unless an enclosing scope owns restoration: a lexical closure is not a
subshell.

### Release overrides the body before a catch

A body fails with `e₁` holding `u`; release fails with `e₂`:

```text
deliver(Err(Error(e₁)), Guard(r, u) :: Try(h) :: K; σ)
→ enter(r, [u, exit_case(Err(Error(e₁)))], Cleanup(Err(Error(e₁)), s₀) :: Try(h) :: K; σs)
⇒* deliver(Err(Error(e₂)), Cleanup(Err(Error(e₁)), s₀) :: Try(h) :: K; σs′)
→ deliver(Err(Error(e₂)), Try(h) :: K; σs′[scope := s₀])
→ enter(h, [record(e₂, σs′[scope := s₀])], K; σs′[scope := s₀])
```

A successful release restores `e₁`. The handler sees the winning error with
scope restored; an enclosing capture still receives release and handler writes.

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
- β consumes its `Arg`, and force retains no consumed frame, so tail recursion
  needs bounded stack, not bounded data. Pending binds, cleanup and captures
  retain their work. The [[map/core/prelude|prelude]]'s list combinators run
  here: `each` and `fold` tail-call themselves, and a callback recursing through
  `map` leaves its pending binds on K
  (`recursion_through_map_uses_the_eval_stack`).
- **Every frame is counted against `session.stack_limit` before its effect.**
  `Slot`, from `reserve`, guards every computational push (default 100 000,
  `--recursion-limit`); only `CallSite` frames are exempt. Each check precedes
  the effect its frame owns. A call's redirect opens no file unless there is
  room for its frame and for those its rule pushes next (`Unmask`, a block's
  arguments). Pinned by `stack_cap_refuses_and_leaves_stdout_untouched` and
  `a_call_with_no_room_for_its_frames_leaves_its_redirect_unopened`.
- **The loop polls once before each computation** (`Stack::eval`), whatever its
  form; a λ only binds, and its body polls. `run_native` polls once more before a
  builtin's body, which a frame or a host may enter with no computation before
  it, and which a redirect that waited to open precedes. So no rule, and no
  redirect, acts under a stop that was in force before it
  (`a_cancelled_run_leaves_a_redirects_file_alone`). No step promises constant
  work.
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
  restores sinks, scopes, handlers, grants, worker parent and provenance and
  aborts redirects and audits. It does not run guard release code; a panic is a defect,
  not a catchable error.

The rationale is [[design/cbpv|CBPV]]; SPEC §§5, 9, 13 and 20 state the
user-visible contract.
