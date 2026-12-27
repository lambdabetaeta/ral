---
status: active
verified_at_commit: a69ebf6f9
verified_at_date: 2026-12-24
anchors: [Line::heard, Line::wait, Liveness, SocketTransport::adopt]
---

# Silence is counted in probes, not in clock

**A peer is dead only by EOF or by unanswered probes this process sent; elapsed time is never evidence of death.** The rule is [[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]].

## Context

- A heartbeat that condemns its peer when the time since the last frame reaches a deadline establishes only that the clock advanced, and assumes this process was running to watch it. A suspended laptop falsifies the assumption: on waking, the first beat finds a last-seen time hours old and reports a dead engine that was never asked anything.
- The engine has the mirror fault: condemning the front-end by elapsed time, a guest resuming beside its host kills the in-flight run.
- The monotonic, boot-time and performance-counter clocks disagree about suspension in three ways across the three host platforms. Choosing one moves which host is wrong; the premise fails, not the clock.

## Decision

- A probe is evidence because this process authored it. The configured deadline becomes a count, deadline divided by interval, and the front-end disconnects once its reader has sat through that many silent intervals, in each of which a `Ping` went out ([[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]]).
- The engine, which sends no probes, counts the poll ticks it ran that returned nothing. A front-end awaiting attachment or teardown counts completed condition-variable timeouts.
- Suspension then needs no detection, slack factor or second clock. A thread that is not scheduled sends no probes and so accuses nobody; it wakes, resumes asking, and the peer gets a full deadline to answer.
- Death is concluded from EOF, which the kernel guarantees and which needs no clock, or from probes that went unanswered. A duration may bound how long a caller waits; it may never decide that a peer died. A silence diagnosis reports the configured deadline, whether the unanswered-probe count or the condition-variable wait budget was exhausted.

## Rejected

- A better clock source, or a slack factor after suspension is detected: each is a second judgment resting on the premise that fails.

## Consequences

- One declared boundary: the socket write deadline is still a span, since a blocked write cannot be counted in probes, so suspending during a stalled write can be reported as a closed connection.

## Where

- `core/src/carrier/socket/front.rs`: `SocketTransport::adopt` sets the deadline.
- `core/src/carrier/socket/line.rs`: `Line::heard` records `Disconnect::Lost(ConnectionFailure::Silent(deadline))`; `Line::wait` gives a wait up without a disconnect; `Line::write_to` records a write failure.
- `core/src/protocol/channel.rs`: `Liveness`, `Liveness::probes`.
- `core/src/carrier/socket/serve.rs`: the engine's silent-tick count.
