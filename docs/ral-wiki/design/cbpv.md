# Call-by-push-value: values and commands

**ral separates inert values from computations, with thunks and force as the only crossing, so data is never re-lexed and bindings are immutable.** The substrate is ordinary call-by-push-value ([[related/call-by-push-value|call-by-push-value]], [[design/types|types]]).

- **Values are inert:** strings, numbers, lists, records, maps, thunks. **Computations act:** they read, write, fail, return a value or await an argument.
- **A thunk `{M}` suspends a computation as a value; `!` forces it back,** and `force(thunk M) = M`. Choice forms (`if`, `case`) step their computation arms directly (unwrapping literal blocks and forcing held values); scoped and recovery forms (`try`, `guard`, `within`, `grant`) take thunks and force the ones they run.
- **A command is a computation `F^w Unit`:** its value is its output, and the grade `w` on `F` says so ([[design/capture|capture]]).
- **Retrieval and forcing are distinct.** `$name` reads a binding's value and never triggers command lookup or handler dispatch; a bare word in head position is resolved and, if it names a thunk, forced ([[design/name-resolution|name-resolution]]).
- **Once captured, data is never re-lexed, split or globbed.** The shell collapse, in which every datum is at once a string, a command name and re-lexable source, cannot arise, nor can the escaping bugs that follow from it.
- **The parameterised block `{ |x| M }` is the one abstraction.** It covers what other shells split across functions, command interceptors, `eval`, subshells and trap handlers: a block is bound, passed, returned or installed as a handler. Currying desugars to nested λs followed by pattern binds, so partial application is uniform; a later parameter shadows an earlier one ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- **Bindings are immutable.** A re-`let` shadows within its lexical scope, and a closure observes the bindings in force where it was written. This gives equational reasoning in the pure fragment and makes `spawn` safe: a spawned block shares nothing mutable ([[design/scoping|scoping]]).
- **The checked core is control syntax plus primitives on values;** shell forms are a separate layer ([[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]]). Application is SPEC §5.2, evaluation order §8.1.

What a runtime value holds is [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]]; how the machine steps it is [[internals/evaluator-machine|evaluator-machine]]. See also [[related/system-c|system-c]] (box = thunk, unbox = force), RATIONALE §"Values and commands", SPEC §2 and §5.
