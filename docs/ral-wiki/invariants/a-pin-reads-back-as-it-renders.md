# A pin reads back as it renders

**Reading a pin returns the canonical re-encoding of the stored card, never the authored value.**

## Why

- The register stores the decoded card, so what is stored is what the column draws, from the same register. Returning the authored value would let a kit carry state the card does not hold, and the register would hold a truth the screen does not show.
- Canonical form is one spelling: a bare mark comes back as a one-mark card. A card with an unknown mark or field is refused where it is written. Two states that render identically read back identically.

## Where

- `impl Datum for Card` (`exarch/src/card/codec.rs`) and the derived forms of its marks (`exarch/src/card.rs`); `Dispatch::pin_read` (`exarch/src/agent/enquiry/pins.rs`) answers only the encoding of the stored `Card`, and `Dispatch::apply_pin` writes only a decoded `Card`, which `ControlState::step_local` (`exarch/src/record/control.rs`) folds into the register. A window folds the same lines (`WindowLog::pins`).
- Tests in `exarch/src/card/codec/tests.rs`: `every_mark_reads_back_as_written` and `one_mark_alone_is_a_card`.

## See also

[[design/pins|pins]], [[map/exarch/cards|cards]].
