# Cancellation is monotone

**A scope's cancellation is the join of the causes on its chain, so a weaker cause never masks a stronger one.**

## Why

- `CancelCause` is a total order, and a node records a cause with `fetch_max`, so a node's cause only rises and a later weaker strike changes nothing.
- A scope reads the join over its chain, walked and never flattened, so a child's cause cannot hide a stronger one on an ancestor, and an ancestor's cannot hide a stronger one on the child.
- `cancelled_at` is set once, so a later, stronger cause keeps the first strike's instant.
- A time limit is a property of its node, read and not fired: past `until` the node counts as struck with `TimedOut` at that instant, joined with its flag as the larger cause and the earlier instant. It needs no thread.
- The poll names the outermost node whose own strike attains the join; that tie-break is the stop's owner.

## Where

- `ScopeNode::cancel` writes the instant, then `fetch_max`es the flag; `resolve` folds each node's `struck` along the chain; `Scope::child_for` sets `until` (`core/src/process/cancel.rs`).
- Pinned by `a_poll_names_the_outermost_node_attaining_the_join`, `a_stronger_cause_keeps_the_first_strike` and `a_limited_scope_times_out_at_its_limit_and_joins_its_parent` (same file).

## See also

[[internals/cancellation|cancellation]], [[invariants/a-strike-buys-one-grace|a strike buys one grace]] (the one mask).
