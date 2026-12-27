# A failed birth is reaped before its request is released

**A child whose birth fails is killed and reaped, its handed-over payload group first, before its terminal state and jail are released.** No exit from a birth leaves a child running, and nothing the child could still be using is released while it lives.

## Why

The request holds the captured terminal state and a guest command's domain. Restoring the terminal while a mode-changing child still runs, or abandoning the domain before its member is dead, would let that child act on state ral believes is settled. A failed birth has no collector to inherit the group witness, so the order is fixed where the birth is: the group is killed through the handle that holds its identity ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]), and the child, still unreaped, pins the id of the fresh group it leads.

## Where

- `Launch::born` (`core/src/process/launch.rs`) holds the child in `UnplacedChild` until it lands. If it does not, `UnplacedChild`'s drop kills the payload group if one was handed over, then the child's own fresh group when `Step::leads()`, then kills and reaps the child. Only then does `born` drop the request, restoring terminal state, and abandon the domain.
- A failed joined launch leaves the borrowed group to its enclosing owner; `detach` leaves its survivor.
- Pinned by `a_failed_birth_releases_its_request_only_after_reaping`, `wrapped_startup_failure_kills_the_transferred_payload_group` and `failed_wrapped_startup_kills_and_reaps_the_wrapper` (`core/src/process/launch/regression_tests.rs`).

## See also

[[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]], [[internals/an-external-end-to-end|an-external-end-to-end]].
