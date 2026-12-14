# A closure keeps only what it mentions

**A thunk value's environment is restricted at formation to the names its body mentions; a value derived from a closed one (a list tail, a component read from it) shares its parent's environment and may hold more.**

## Why

A closure that captured the whole session environment would keep every earlier binding resident, so no name could expire while any closure formed after it was alive. Narrowing ρ to occ(M) changes nothing observable, only residency. Restricting at every list step would make a loop over a list quadratic, which is why a tail keeps its list's environment ([[decisions/260926_a-closure-keeps-only-what-it-mentions|the decision]]).

## Where

- `ValClos::thunk` restricts to `node.occ()` (`core/src/ir/value.rs`); `ValClos::close` does the same for a list, record or map literal and pulls missing direct names from Σ (`core/src/shell/runtime/close.rs`). `ValClos::from_parts` debug-asserts that ρ binds every direct name of the syntax.
- Restriction that drops nothing returns the same allocation (`Env::restrict`, `core/src/ir/env.rs`).
- Pinned by `a_block_captures_only_the_names_it_mentions` and `a_recursive_group_captures_what_it_mentions` (`core/src/shell/evaluator/machine.rs`), and `restrict_is_the_identity_when_it_drops_nothing` (`core/src/ir/env.rs`).

## See also

[[internals/evaluator-machine|evaluator machine]], [[internals/binding-leases|binding leases]], [[decisions/261112_runtime-values-are-value-closures|runtime values are value closures]]
