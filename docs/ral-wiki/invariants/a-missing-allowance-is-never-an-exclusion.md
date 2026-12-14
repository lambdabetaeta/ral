# A missing allowance is never an exclusion

**Absence of evidence is never stored or composed as an exclusion: a meet writes no default as a deny, and a refusal for lack of an allowance names the missing permission.**

## Why

An exclusion holds under every spelling of its name ([[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]]), so a default written down as one would withhold other spellings no layer asked to withhold. A refusal that blames an exclusion for a gap sends the author to remove a rule that is not there.

## Where

- `Table::meet` keeps an allowance where both sides support it and joins only written exclusions; `Table::withheld` returns `Withheld::MissingAllowance` when no exclusion matches (`core/src/authority/policy/table.rs`).
- Pinned by `the_meet_writes_no_default_as_an_exclusion` and `no_rule_is_neither_and_withheld_as_a_missing_allowance` (`core/src/authority/policy/exec.rs`), and the properties `the_exec_meet_and_join_are_pointwise_on_evidence` and `the_fs_meet_and_join_are_pointwise_on_evidence` (`core/src/authority/policy/table.rs`).

## See also

[[design/authority-tables|authority-tables]], [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]].
