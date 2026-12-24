# A same-thread body runs in the caller's shell

**Forcing a block or applying a function runs the body in the caller's shell; a new shell is made only for a separate thread or a child.**

## Why

A β-step is one step over one threaded store: it extends the environment and passes the store on. A body run in a second shell would need every session component copied across by hand, and any component omitted would be silently disconnected; a forgotten terminal lease, for one, would strand every foreground external inside a function or handler body.

## Where

- A session is built by exactly two struct literals: `Shell::construct`, reached by `Shell::fresh` and `Shell::child_of` (`core/src/shell/runtime/state/construct.rs`), and `Shell::child`, reached by `spawn_thread` for a worker or pipeline stage and by `join_session` for an aside, a hook's or a run's (`state/inherit.rs`). The `Shell` doc in `state/mod.rs` states this.
- The machine's force and apply paths take `&mut Shell` and have no constructor (`core/src/shell/evaluator/machine.rs`).
- Not mechanically enforced beyond the two literals: a review rule.

## See also

[[internals/evaluator-machine|evaluator machine]], [[design/scoping|scoping]], [[design/cbpv|cbpv]]
