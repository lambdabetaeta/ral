# A run's status is a function of its ending

**A run's exit status is computed from its ending and stored nowhere, so a computation that returns, whatever it returns, exits 0.**

## Why

- A `Bool` is data, not a verdict ([[design/failure|failure]]); a stored last status would make `false` a verdict again at the process boundary.
- With no register there is nothing to reset on a function entry, mirror in the protocol, or restore at a panic checkpoint.
- A script whose last statement is `false` exits 0; `exit n` exits `n`; a failure exits with its code.

## Where

- `impl ExitCode for Ending` maps `Ok` to 0 and every other arm to its code (`core/src/fact/ending.rs`); `impl ExitCode for Break` does the same for the machine's halts (`core/src/shell/runtime/flow.rs`); `Report::code` delegates for a run, and is 125 for a refused or faulted one (`core/src/protocol.rs`).
- No last-status variable exists in `core/`, `ral/` or `exarch/` source; `docs/SPEC.md` §7.4 and §21.7 state the rule.

## See also

[[decisions/260830_status-is-the-outcome|status-is-the-outcome]], [[design/endings|endings]], [[invariants/a-failure-never-exits-zero|a-failure-never-exits-zero]].
