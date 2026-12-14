# An exclusion beats every allowance

**A request is permitted exactly when some allowance supports it and no exclusion refuses it, so no deeper directory, exact file, carrier, linker or later layer reopens an exclusion, in the guard or the kernel.**

## Why

Deny-overrides is the fail-safe combining choice: where rules disagree the outcome is a refusal, so adding a rule never widens what an exclusion protects ([[related/access-control-algebra|access-control-algebra]]). It also makes an exclusion local: what it withholds does not depend on the allowances around it. Specificity decides nothing, and a meet joins its layers' exclusions.

## Where

- `Evidence::permits` is `positive && !negative` (`core/src/authority/policy/lattice.rs`); `Table::meet` joins exclusions (`core/src/authority/policy/table.rs`).
- `live_support` drops every file an exec or fs exclusion covers before the kernel sees it (`core/src/authority/sandbox/projection.rs`).
- Pinned by `an_exclusion_beats_a_file_and_a_deeper_dir`, `a_stacked_deeper_allow_does_not_lift_an_exclusion` and `a_veto_beats_a_file_allow` (`core/src/authority/policy/exec.rs`).

## See also

[[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]], [[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]].
