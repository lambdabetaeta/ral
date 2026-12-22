# A release cannot consume the ending

**A guard's release observes the body's ending but cannot replace it by returning; a release that halts pre-empts it.**

## Why

- A release that could return a value in place of a halt would let a cleanup swallow a failure, an `exit` or a stop, as Python's `__exit__` can.
- A cleanup whose failure cannot fail the computation makes its failures unreportable: the exit status would say success and neither `try` nor `audit` would see it.
- Log-and-continue is the caller's to spell, with `try` in the release.

## Where

- `Stack::guard_release` saves the body's outcome in `Frame::Cleanup`, which returns it on a returning release and is unwound by a halting one (`core/src/shell/evaluator/machine.rs`).
- Pinned by `tests/run/lang/guard-release-preempts-exit.ral` and `guard-release-observes-exit.ral`.

## See also

[[decisions/261111_a-guard-acquires|a guard acquires]], [[design/failure|failure]].
