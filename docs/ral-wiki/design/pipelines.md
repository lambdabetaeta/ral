# Pipelines are positional pipes

**`|` is a positional pipe from a stage's stdout to the next stage's stdin: a stage feeds the next by writing, no value crosses an interior edge, and the pipeline's value is its last stage's.**

```text
Γ ⊢ M : F^ε Unit       Γ ⊢ N : F^ε' B
──────────────────────────────────────
        Γ ⊢ M | N : F^ε' B
```

- Every interior edge is an operating-system pipe fixed by stage position alone. Whether a stage is a ral computation or an external program changes nothing about the wiring.
- A returned value is never serialised onto an edge; only what a stage writes crosses. A stage that writes nothing gives its reader EOF, and a reader need not read.
- The pipeline's value is the last stage's value; every other stage contributes its verdict and its audit trail.

```ral
!{ return () } | cat              # cat reads EOF
!{ echo hi } | cat                # cat reads "hi"
echo hi | !{ return 5 }           # the consumer ignores stdin; the pipeline returns 5
yes | !{ return 5 }               # terminates: continued writes to a dead edge cut yes
```

## Stage typing

Each rule constrains one stage, never a pair of neighbours.

- **A stage is ready to run.** It has shape `F A`, never a function awaiting an argument: `echo hi | !{ |x| echo $x }` is T0011, whose help says to apply the function rather than pipe into it.
- **A stage is a computation.** A value, a block written out included, reads and writes nothing, so it is no stage unless a `!{…}` inside it does ([[invariants/a-redirect-or-a-pipe-acts-on-a-computation|a-redirect-or-a-pipe-acts-on-a-computation]]).
- **A non-final stage returns `Unit`,** in any grade: its contribution is what it writes. `!{ return 3 } | cat` is T0011. `each { … } $xs | cat` is accepted: `each` streams what its body writes.
- **A decoder stands only last.** `from-json` and the other `from-*` decoders return a value and write nothing, and no decoder's result can be `Unit`: that of `from-lines` is known, and that of `from-json` has the kind `nonunit` ([[invariants/no-use-takes-decoded-data-as-unit|no-use-takes-decoded-data-as-unit]]).
- **A stage after `|` does not bind its own stdin.** `a | b < f` and `a | b << w` are T0070: the redirect would answer every read `b` makes and leave `a` writing for nobody. Drop the pipe, run the producer as its own statement, or `spawn` it. The check reads the stage's root command (the tail of any leading `let` or sequence) and nothing deeper, so a redirect on one command inside a block stays legal.

## The last stage

- A decoder is a legal last stage, so a decoded value is bound, not piped: `let document = cat data.json | from-json`. Values compose by application and `let`; the pipe is not a second way to compose them.
- The last stage is otherwise unconstrained: a computation there may return anything, a block included.
- A final stage wrapped in a binding is captured: its buffer takes what it writes ([[design/capture|capture]]).

## Stages and their environment

- A stage is a subshell for mutation: its `cd`, environment, handler and module changes do not flow back. Only the bytes on the pipe, the last stage's value and the recorded audit cross out.
- What a `^` head makes is bound before the pipeline if it forces nothing, so its program is looked up before any stage starts. One with a `!{…}` in it is computed in its stage, and looked up there. Were every head left in its stage, `a | ~/nope` would run `a`; were every head bound first, `a | ^!{ cd sub; return 'cat' }` would move the shell. An argument never leaves its stage.
- Stage 0 reads the shell's stdin. Where the terminal is lent to the pipeline (at a prompt or in a script, captured or not), an external stage 0 inherits it and a reading builtin in a ral stage refuses it ("standard input is a terminal"). Where it is withheld (exarch, a worker), stdin is empty: a ral reader gets EOF at once, an external reads `/dev/null`.

## Failure and the cut

- A stage's failure propagates and cancels no sibling; the pipeline's verdict is the strongest halt among its stages. Recovery is `?` and `try`; branching is on `Bool` ([[design/failure|failure]]).
- **A stage is cut on evidence of a dead write, not on reader exit alone. The pipeline forgives a stop attributable to that cut, not an independently settled failure** ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).

## Rejected

- **A value edge** (`x | f` applying `f` to `x`'s value). It makes `|` two operators told apart by the value's shape and needs a typed channel between threads and processes; application and `let` already compose values.
- **The pure-pipe equation `x | f = f !{x}`, with the pipe iterating step streams.** A runtime recogniser and the checker's mirror of it must agree on a value's shape, and they did not: the `` `done `` arm returned `Unit` where the checker had typed the element, and swallowed a payload-carrying `` `done ``. The pipe never inspects a value; streams are eliminated by explicit combinators.
- **Interior edges typed by per-stage input and output modes.** A byte stream may be empty and a process may ignore its input; opaque externals make both unknowable, so such a contract is a false typing judgment.
- **Refusing a stage or a redirected command because its type is a block.** `make-job x > log` may write while it builds the block it returns. A rule on the type also needs the premise `A ≠ U C`, undecidable while `A` is a variable and unstable under instantiation. The rule on values is of another sort: it reads the form alone, and a variable is a value as what replaces it is, so `cat f | { from-line }` and `let s = { from-line }; cat f | $s` get one verdict.
- **Folding a sequence's non-final bytes into a binding** (a capture-all `!{ … }`). It conflates effect with value and makes the bound value disagree with its static type; a binding observes the sequence's final computation ([[design/capture|capture]]).

## See also

[[internals/pipeline-execution|pipeline-execution]] (resolve, connect, anchor, start), [[internals/pipeline-collector|pipeline-collector]] (settling), [[decisions/260902_stages-are-threads|stages-are-threads]], [[design/types|types]], [[design/codecs|codecs]]; `docs/SPEC.md` §9, §19.10.
