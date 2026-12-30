# A signal only raises a cause

**A signal handler only raises a cause, which a scope reads at its next poll.**

## Why

- A handler holds no scope and may do only async-signal-safe work. Aliasing a run's flag from a handler races the flag's lifetime; raising an ambient cause is one atomic operation.
- A scope reads it, so nothing is delivered: a signal has no address, and a host has only to make a scope before what it wants stopped.

## Where

- `heard` is all that a handler does (`core/src/process/signal.rs`): atomic updates and a reaper kick, or the third signal's exit. A scope reads in `struck` (`core/src/process/cancel.rs`); `forward_ambient` wakes a host that must act.
- Pinned by `a_scope_until_a_signal_hears_only_what_comes_after_it` and `a_forwarder_hears_what_it_is_owed` (`core/src/process/cancel.rs`).

## See also

[[invariants/an-interactive-interrupt-never-escalates|an interactive interrupt never escalates]].
