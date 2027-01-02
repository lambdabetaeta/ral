# A bound leaves a trace

**What a session accumulates is bounded, and whatever a bound refuses, cuts or lets go is told to the one it concerns or written in the log; what has no bound is named on this page, with the figure of `/status` in which it is seen.**

## Why

- What a bound drops without a trace is debugged by restarting the process.
- A figure of `/status` takes in whatever is added to it, so a new accumulator needs no line of its own.

## Where

Not mechanically enforced: a review rule.

Bounded, each with its test:
- live jobs, 64, then refused (`reserve_admits_at_most_cap_under_concurrent_racing`);
- unclaimed results, 256 calls, in the log (`retention_reaps_a_settled_worker_at_its_bound`);
- idle names, 256 calls, in the log (`a_ready_boundary_announces_an_idle_prune_once`);
- the words of unread endings, 64 MiB, then cut (`unread_endings_are_cut_but_never_dropped`);
- the chat, summarized or truncated (`the_judgment_at_and_around_each_line`).

A cache that is made anew, such as drawn rows, needs no trace.

Without a bound, by figure (`exarch/src/agent/status.rs`):
- *exarch memory usage:* agents, ended ones too, the index of turns, waiting messages, timers, pins, and the values of names in use (*shell memory usage* where the shell is elsewhere);
- *user interface:* its blocks since `/clear`;
- *size of session on disk:* the record;
- *temporary files.*

Memory is measured by `Footprint` (`core/src/process/footprint.rs`; `memory_written_is_counted_as_own`).

## See also

[[design/residency|residency]], [[internals/binding-leases|binding-leases]].
