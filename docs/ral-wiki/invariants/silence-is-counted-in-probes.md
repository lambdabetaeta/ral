# Silence is counted in probes

**A peer is declared dead only by EOF or by unanswered probes this process sent; elapsed time is never evidence of death.**

A configured deadline is turned into a count of probes, and the front-end's heartbeat disconnects only when that many `Ping`s have gone unanswered; every frame received clears the count. The engine, which sends no probes, counts the silent polls it ran.

## Why

- A clock measures this process's absence as readily as the peer's silence: a suspended host wakes to a last-seen time hours old and would accuse a live peer.
- A process that is not scheduled sends no probes, so it accuses nobody, and the peer gets a full deadline after it resumes.
- The one declared exception is a blocked write, whose deadline is a span because a write cannot be counted in probes.

## Where

- `spawn_heartbeat` (`core/src/carrier/wire/front.rs`) records `Disconnect::Lost(ConnectionFailure::Silent(duration))` on `unanswered >= Liveness::probes()` (`core/src/protocol/channel.rs`); the engine's silent-tick count is in `core/src/carrier/wire/serve.rs`.
- Pinned by `a_peer_is_condemned_by_unanswered_probes_not_by_elapsed_time` (`core/src/carrier/wire/front/tests.rs`).

## See also

[[decisions/260920_silence-is-counted-in-probes|silence-is-counted-in-probes]], [[design/engine-protocol|engine-protocol]].
