# A pin reads back as it renders

**Reading a pin returns the canonical re-encoding of the stored card, never the authored value.**

## Why

- The register stores the decoded card, so what is stored is what the column draws, from the same register. Returning the authored bytes would let a kit carry state the decoder discards, such as an unknown mark's payload, and the register would hold a truth the screen does not show.
- Canonical form is one spelling: a bare-string span or bare mark the decoder accepts comes back tagged, and an unknown mark comes back as the plain text it degraded to. Two states that render identically read back identically.

## Where

- `encode_card` in `exarch/src/card/encode.rs`, the inverse of `value_to_card` (`exarch/src/card/decode.rs`) on the decoder's image; `Dispatch::pin_read` (`exarch/src/agent/enquiry/pins.rs`) answers only `encode_card` of the stored `Card`, and `Dispatch::apply_pin` writes only a decoded `Card`, which `ControlState::step_local` (`exarch/src/record/control.rs`) folds into the register. A window folds the same lines (`WindowLog::pins`).
- Tests in `exarch/src/card/encode/tests.rs`: `round_trips_every_mark_with_optionals` and `sugar_normalizes_through_a_round_trip`.

## See also

[[design/pins|pins]], [[map/exarch/cards|cards]].
