# A discarded value is ready

**A value whose result is thrown away — a non-tail part of a sequence, or the program itself — must be a computation ready to run, never a function awaiting an argument.**

## Why

Nothing will ever supply the rest of a discarded function, so the statement did nothing; refusing it names the missing argument instead of dropping it silently. A sequence's *tail* is not discarded: it is the block's value, and `{ |x| $x }` is a block whose value is a function. This is the demand a [[design/pipelines|pipeline]] stage already meets (a stage must be ready to run), generalised from a stage to any discarded value.

Readiness is separate from arity. Under-application builds a partial application, which is refused wherever a producer is wanted, a discarded statement being one such place; bare `cd` as a statement reads `` `cd` takes 1 argument, `path`, but this call gives it none ``.

## Where

- `Generator::statement` checks a discarded computation against a ready producer under `Reason::DiscardedValueShape` (`core/src/typecheck/generate.rs`, `core/src/typecheck/error.rs`); join arms and scope bodies receive the same expectation, so the clash lands at the offending tail leaf.
- Pinned by `discarded_join_and_scope_statements_push_ready_shape_to_offending_leaf` (`core/tests/integration/api/typecheck.rs`).

## See also

[[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]], [[design/pipelines|pipelines]].
