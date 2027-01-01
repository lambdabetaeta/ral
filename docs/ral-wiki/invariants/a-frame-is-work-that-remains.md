# A frame is work that remains

**The machine's stack holds a frame only where a value or a break has work left to do; a change of what a computation inherits is no such work.**

## Why

- So a scope costs nothing at the tail, a loop through `within [env:]` runs in constant space, and β keeps the `ψ` in force.
- A function's arguments are then on top of the stack when it wants them: to take one, or to deliver an outcome, looks at the top alone. One question is asked of the whole stack, whether a `>` is the last act of a stage (`Stack::left`).

## Where

- `Elim` and `Frame` (`core/src/shell/evaluator/machine.rs`): each frame is resumed under the `ψ` it was pushed under; `within` without `dir:`, `grant` and an arm push none.
- Test: `visible_tail_calls_keep_a_bounded_stack_and_restore_the_register` (`core/src/shell/run/tests.rs`) pins it for `within [env:]`; for the other scopes it is a review rule.

## See also

[[internals/evaluator-machine|evaluator-machine]], [[design/scoping|scoping]].
