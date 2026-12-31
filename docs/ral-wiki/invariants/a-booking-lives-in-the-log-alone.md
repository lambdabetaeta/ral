# A booking lives in the log alone

**A booked wakeup is a row of the log and nothing beside it: no timer is armed for it, and only its agent's own loop fires it.**

## Why

- Kept twice, a booking and its timer can disagree, and each end, `/clear` and resume must mend the pair. Read from the log, a wakeup is neither lost nor fired twice by a crash: the fire is one line, which posts the wakeup and advances or consumes the booking.
- The loop sleeps at most a minute toward the first booking, since its clock stops while the machine sleeps; a missed one fires once.

## Where

- `State::first_booked` and `poll` (`exarch/src/exarchate/mailbox/next.rs`), `Guard::fire_due` (`exarch/src/exarchate/mailbox/ops.rs`), `PreState::fire` (`exarch/src/record/decision/build.rs`), and `fire_due` for a resume (`exarch/src/record/recover.rs`).
- Witnesses: `a_booking_long_past_fires_once_and_a_clock_set_back_fires_nothing` and `a_booking_bounds_the_park_and_a_held_one_does_not` (`exarch/src/exarchate/mailbox/tests/wakeups.rs`).

## See also

[[replaying-the-log-rebuilds-the-live-state]], [[restart-is-not-input]].
