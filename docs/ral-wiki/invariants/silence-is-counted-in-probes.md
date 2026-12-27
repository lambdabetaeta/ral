# Silence is counted in probes

**A peer is declared dead only by EOF or by silence that this process sat through while it was probing; elapsed time is never evidence of death.**

A configured deadline is turned into a count of the reader's own waits. The front-end pings once an interval and its reader waits for as long at a time, so each silent wait has a ping unanswered behind it, or a frame that is still being written; the engine, which sends no probes, counts thirtieths of its deadline. Any byte clears the count, inside a frame as between two, so a slow frame is alive and a frozen one is not. A reader that is not waiting, because its own side takes nothing, counts nothing.

## Why

- A clock measures this process's absence as readily as the peer's silence: a suspended host wakes to a last-seen time hours old and would accuse a live peer.
- A process that is not scheduled neither probes nor waits, so it accuses nobody, and the peer gets a full deadline after it resumes.
- The one declared exception is a blocked write, whose deadline is a span because a write cannot be counted in probes.

## Where

- `channel::Channel::read_frame_at` (`core/src/protocol/channel.rs`) tells of each wait; `Line::heard` (`core/src/carrier/socket/line.rs`) records `Disconnect::Lost(ConnectionFailure::Silent(duration))` at `Liveness::probes()`; the engine's count is in `core/src/carrier/socket/serve.rs`.
- Pinned by `a_peer_without_a_byte_for_the_deadline_is_condemned`, `a_frame_that_trickles_in_is_a_sign_of_life` and `a_flood_of_events_waits_for_room_and_none_is_lost` (`core/src/carrier/socket/front/tests.rs`), and `a_front_end_that_falls_silent_is_treated_as_dead` (`core/src/carrier/socket/serve/tests.rs`).

## See also

[[decisions/260920_silence-is-counted-in-probes|silence-is-counted-in-probes]], [[design/engine-protocol|engine-protocol]].
