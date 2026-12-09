# Control flow is library; eight operators are syntax

**ral reserves eight named operators: seven scope a runtime extent; `use`
links a module at check time.** The seven are `within`, `grant`, `try`,
`guard`, `audit`, `spawn`, and `gather`: each needs a machine frame or worker
across an operand's whole dynamic extent. Ordinary Hindley–Milner typing is
no criterion: `try`, `guard` and `gather` have HM types.

- `try` intercepts errors and passes the error record to its handler.
- `guard ACQUIRE BODY RELEASE` shields acquisition, installs release before
  the body's first poll, then releases with the resource and ending. Release
  observes but cannot consume that ending; its own halt pre-empts it
  ([[decisions/261111_a-guard-acquires|a-guard-acquires]]).
- `within`, `grant` and `audit` scope handlers and context, capabilities and
  observation ownership respectively, persisting across tail calls.
- `spawn` runs a block on an owned worker. Its optional title is a syntactic
  operand, not a function's optional argument
  ([[invariants/fixed-arity|fixed-arity]]).
- `gather` owns births over its body's extent: join on return, cancel and
  drain on halt ([[decisions/261020_gather|gather]]).
- `use` links a written path under Σ during checking; its linked body runs
  when evaluated ([[decisions/260606_cacheless-module-loader|module linking]]).

**Functions over thunks remain functions.** `map`, `for`, `retry`, `attempt`
and `with-temp-*` compose the existing operators without needing a frame of
their own. A native attempting to implement a runtime-extent operator must
instead enter `machine::apply`: a nested machine loses tail position and meets
`NESTED_MACHINE_LIMIT`.

**`gather` cannot be written over `guard`, because a release sees only what
was bound when it was installed.** ral has no mutable cell, so a worker born
later reaches a release only through another frame, i.e. by nesting.

- `par`'s live set is a sliding window: it is threaded through the
  scheduler's accumulator, and every birth and every settle changes it.
- A `guard` per birth can name each handle, but it takes the recursive call
  out of tail position. Nesting depth is then the item count, and a large
  `par` exceeds the stack limit.
- One `guard` over a fixed partition into lanes keeps the depth constant,
  but loses load balancing, and a failure is seen in lane order rather than
  in time.
- A *brood* has a lexical lifetime and a membership that grows at run time,
  i.e. it is a scoped mutable cell specialised to handles. Haskell's
  `ResourceT` has the same shape
  ([[related/structured-concurrency|structured-concurrency]]).

The obstruction is conjecturally a lower bound: with lexical brackets as the
only cleanup construct and no mutable state, guaranteed cleanup of a
FIFO-shaped live set of n resources needs nesting of depth Ω(n). A nursery
would then not be macro-expressible (Felleisen 1991) from brackets. The
conjecture is unproved.

Capture `!{…}` and redirection scope `Frame::Capture` and `Frame::Redirect`,
but are not named forms: they belong to command and block notation. `if`,
`case` and `?` are syntax for another reason: their alternatives are syntax,
not a single ordinary value
([[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]]).

Audit ownership is detailed in [[design/audit|audit]]: `audit` hands a trail
back as data, paired with the body's outcome; the other operators are
transparent to its collection.

See [[design/failure|failure]], [[design/scoping|scoping]],
[[design/effects-handlers|effects-handlers]], [[design/grant|grant]].
Cite: RATIONALE §"The grammar is the residue"; `docs/SPEC.md` §3.6, §8.
