# A signal only raises a cause

**A signal handler only raises a cause; runs learn of it cooperatively at their next poll.**

## Why

- A handler holds no scope and may do only async-signal-safe work. Aliasing a run's flag from a handler races the flag's lifetime; raising an ambient cause is one atomic operation.
- No scope folds an ambient cause. A host forwards it to the scopes it faces, which strike like any other cancel, so a signal has no second delivery path to forget.

## Where

- The handlers `interrupt`, `shutdown` and `abort` call only `request_interrupt` or `request_root_cancel`, bar the ladder's `_exit` (`core/src/process/signal/unix.rs`); each is one atomic update plus a reaper kick, and `forward_ambient` hands the cause to the host (`core/src/process/cancel.rs`, whose header states that no scope folds either cause).
- Pinned by `a_forwarder_hears_what_it_is_owed` (`core/src/process/cancel.rs`).

## See also

[[decisions/260706_signals-are-causes|signals are causes]], [[invariants/an-interactive-interrupt-never-escalates|an interactive interrupt never escalates]].
