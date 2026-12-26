# The type system

**ral is Hindley–Milner with let-polymorphism over [[design/cbpv|CBPV]]: value and computation sorts, kinded variables, row-typed records and a producer grade on `F`, with no annotations and no value restriction.**

## Sorts

- **Value types** describe inert data: `Unit`, `Bytes`, `Bool`, `Int`, `Float`, `String`, lists `[A]`, maps `Map A`, records and their dual variants over rows, the thunk `{C}`, the graded handle `Handle^ε A`, and variables.
- **Computation types** are `F^ε A` (produces an `A`), `A → C` (a function of one value) and variables. A block with parameters has the value type `{A → C}`.
- A block `{ … }` is a thunk and `!` forces it; no other construct moves between the sorts ([[design/cbpv|cbpv]]).
- A variable is a type, computation, row or grade variable.
- Application is CBPV application (`A → C`), and where arguments remain after a producer, inference inserts the counit of `F ⊣ U`, `F (U C) → C`: `make 2 3` is `make 2 to h. (force h) 3`.
- **The insertion is forced wherever the head's type is known.** Applied to a value, `A → C` admits only application and `F^ε B` only the counit, with `B ≐ U C` and so `ε = p`: a returned block is never captured, and `B` need not be known. A head of unknown type, as a parameter's, is taken for a function: the one guess, made from what comes before it as a `let`'s is ([[design/capture|capture]]).
- Arguments are values, so the split moves no evaluation. `{ |a b| M } : {A → B → C}` and `{ |a| return { |b| M } } : {A → F (U (B → C))}` are called alike and are not interchangeable as arguments; `{ |a b| f $a $b }` wraps either as the first.
- A head `∀α:any. A… → F α` with no `α` among its parameters never returns, by parametricity. An argument past its arity would be dropped, so it is refused.

## Grades

- `F` carries a producer grade `ε ∈ {p, w}` or a grade variable. `F^p A` produces a value; `F^w Unit` is a *command*, whose value is its output.
- A grade says how a result is produced, not whether anything is written, so it is a producer kind and not an effect: there is no effect algebra on grades ([[related/call-by-push-value|call-by-push-value]]).
- Output pairs only with `Unit` ([[invariants/output-grade-pairs-only-with-unit|output-grade-pairs-only-with-unit]]).
- Where grades come from, how a binding fixes one, and how types print are in [[design/capture|capture]].

## Kinds

- A type variable carries a kind on the chain **number ⊂ numeric ⊂ scalar ⊂ nonunit ⊂ data ⊂ any**. A kind admits the heads whose least kind lies at or below it; two variables unite at the smaller kind.
- Each operator states the kind it takes: arithmetic and ordering `number`, `int`, `float` and a status `numeric` (a number, or text that spells one), interpolation and redirects `scalar` (a program's argument is one too, judged by its head without kinding its variable: [[invariants/exec-argv-is-words|exec-argv-is-words]]), `==` and the encoders `data`. A boundary's result has the kind `nonunit`. A helper over them keeps its generality: `let log = { |n| echo "n: $n" }` is `∀α:scalar`.
- `data` is deep: no function or handle occurs at any depth.
- There are no dictionaries ([[decisions/260930_operators-are-kinded|operators-are-kinded]]).

## Records, maps and tables

- Records are row-polymorphic; the row algebra, the update rule and what is rejected are in [[design/row-types|row-types]].
- Records type labels and maps type data; a total option table is a closed record type ([[design/records-and-maps|records-and-maps]]).
- A leaf's value type is fixed by where it is written, a bare word being text and a numeral in `$[…]` a number, never by the hole it lands in, so no defaulting rule touches a leaf ([[invariants/a-word-is-its-text|a-word-is-its-text]]).

## Where the other rules live

- A pipeline stage feeds the next by writing, and a decoder ends the pipeline: [[design/pipelines|pipelines]].
- Branching forms take thunks and join their arms in source order: [[design/scoping|scoping]].
- A handler arm is checked at its position's type: [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]].
- A name with a first-class `$name` form has fixed arity: [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]].
- The unifier, ranks and sealing are narrated in [[internals/type-inference|type-inference]].

## Soundness

Inference needs no annotations. Generalisation happens at a `let` and rests on three legs.

- **Recursion follows strongly connected components.** A non-recursive binding generalises at its binding point. A mutually recursive group is monomorphic within itself and generalises when its fixed point is reached.
- **No value restriction is needed.** Bindings are immutable, so there are no polymorphic references. CBPV's `Bind` runs a computation before binding its result, so what is generalised is a value whose effect has already happened. Whatever an effectful right-hand side can still emit is typed independently of the variables the bind generalises: values pass through the scheme, bytes are untyped, and a failure carries an error of a closed data type. The last is required, because a failure raised inside a generalised right-hand side escapes the bind and preservation holds only because its payload mentions no generalised variable.
- **Boundary variables are weak.** A boundary admits data against the type the checker solved at its call, so its result carries *weak* variables that a `let` never quantifies: one type per unit ([[decisions/260930_a-let-generalises-what-is-not-weak|a-let-generalises-what-is-not-weak]], [[invariants/a-boundary-returns-data|a-boundary-returns-data]], [[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]]).

The evaluator relies on this: a value of a shape that the types rule out, or a name that nothing binds, is `InvariantFailure::IllTyped` or `Unbound`, which says that ral and not the program is at fault. What types do not say (bounds, missing keys, lengths, overflow, text that spells no number, UTF-8, argument words) is refused in the program's own terms, and so is a row of `to-csv` that is no record, since that builtin's scheme leaves its rows open. Decoded data is admitted against the checker's type before it is used, so it upholds the same ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]). Tested by `no_wrong_program_reaches_the_evaluator_s_own_refusal` (`core/tests/integration/api/ill_typed.rs`).

## See also

[[design/capture|capture]], [[design/pipelines|pipelines]], [[design/scoping|scoping]], [[related/rows-and-handlers|rows-and-handlers]] (the effect typing ral declined), [[map/core/typecheck|typecheck]] (where the checker lives). The formal rules are `docs/SPEC.md` §§16–20.
