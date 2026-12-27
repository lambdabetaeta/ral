# Core names the operation, exarch its appearance

**Core reports what it did as an observation that carries no mark; only exarch turns an observation into a card.**

## Why

- Every redirect and exec the model performs is observed where it happens, in the runtime, so coverage does not depend on which helper issued it.
- Core therefore needs no card vocabulary and leaks no presentation to hosts; each host chooses which observations it draws, and a second host (headless, the GUI) reads the same fact.
- The observation is the one vocabulary shared with the audit trail, `--audit` and the protocol ([[design/audit|audit]]).

## Where

- `Observation` and `Observed` in `core/src/fact/observation.rs` hold paths, modes, argv, statuses, outcomes and byte images, and no `Role`, mark or style.
- `DrawnObservation::of` and `observation_card` in `exarch/src/card/observation.rs` are the one place a host decides which observations are drawn and composes their card; `decode_surface` (`exarch/src/shell_eval/surface.rs`) calls them.
- Not mechanically enforced: a review rule. No test forbids a presentation field in core's observation.

## See also

[[design/transcript-graphic|transcript-graphic]], [[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]], [[map/exarch/cards|cards]], [[decisions/261022_typed-sites|typed-sites]].
