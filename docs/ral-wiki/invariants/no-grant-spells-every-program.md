# No grant spells every program

**No grant value can say "every program": an exec table holding `Any` arises only by extending an omitted exec axis.**

## Why

A spelling for "every program" would be a second form of an omitted exec axis, and the two disagree once stacked: an omitted axis is `t` and restricts nothing, while a supplied table's allowances still name run places. With one origin, "restricts nothing" and "runs everything" are one fact. `Any` has no negative form, so every program is lessened by exclusions, never excluded.

## Where

- Outside tests `ExecAllow::Any` is built from policy only by `ExecRules::join_top` (`core/src/authority/policy/exec.rs`), reached through `Grant<Resolved>::extend`; the wire form of an already-resolved stack restores it (`Datum for ExecAllow`, `core/src/authority/policy/exec.rs`). `Grant<Resolved>::with_every` is `cfg(test)` (`core/src/authority/policy/lattice.rs`).
- The parser refuses an exec key other than `allow` and `deny`, and the freeze a file key naming the root.
- Pinned by `a_grant_resolves_both_sets_and_spells_no_any` (`core/src/authority/policy/exec.rs`) and `a_grant_value_spells_no_every_and_a_repeat_adds_nothing` (`core/src/authority/policy/lattice_tests.rs`).

## See also

[[design/authority-tables|authority-tables]], [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]].
