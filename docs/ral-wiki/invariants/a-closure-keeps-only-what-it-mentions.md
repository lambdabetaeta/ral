# A closure keeps only what it mentions

**Only a thunk carries an environment, restricted at formation to the names its body mentions free; containers hold evaluated values directly and retain no parent environment.**

## Why

A closure that captured the whole session environment would keep every earlier binding resident, so no name could expire while any closure formed after it was alive. Narrowing ρ to occ(M) changes nothing observable, only residency. Because a binder's names are not free under it, a redefined function, recursive or not, lets its predecessor go. Because containers hold evaluated values directly with no environment, projecting a field or taking a list suffix drops unreferenced siblings immediately.

## Where

- `Value::thunk` and `Value::thunk_node` restrict to `node.occ()` (`core/src/shell/runtime/value.rs`); `Value::close` denotes positive value syntax directly into evaluated values (`core/src/shell/runtime/close.rs`).
- Restriction that drops nothing returns the same allocation (`Env::restrict`, `core/src/shell/runtime/env.rs`).
- Pinned by `a_closure_captures_only_the_names_it_mentions` and `a_redefined_recursive_function_lets_its_predecessor_go` (`core/src/shell/evaluator/machine.rs`), `occ_leaves_out_what_a_binder_binds` (`core/src/ir/tests.rs`), `a_projected_closure_retains_only_what_its_own_body_mentions` (`core/src/shell/runtime/close.rs`), `fifo_queue_drops_every_dequeued_element` (`core/src/shell/runtime/value/list.rs`), and `restrict_is_the_identity_when_it_drops_nothing` (`core/src/shell/runtime/env.rs`).

## See also

[[internals/evaluator-machine|evaluator machine]], [[internals/binding-leases|binding leases]]
