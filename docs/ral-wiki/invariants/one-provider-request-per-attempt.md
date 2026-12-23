# An owned whole-history provider request is built once per HTTP attempt

**An owned whole-history provider request is built only by the wire manufacturer, inside the retry closure, once per HTTP attempt.**

## Why

- genai consumes a request by value, so any request kept across attempts exists only to be cloned again; a retry storm would multiply whole-history copies.
- Cache breakpoints (on Anthropic's own protocol only: the system prompt and the last two messages) are marked on that one owned copy, never on the shared messages, so a retry, fork or eviction still lands on a cached prefix.

## Where

- `Sealed` and `manufacture` in `exarch/src/provider/wire.rs`: `Sealed` wraps the request and is deliberately not `Clone`, so a built request cannot be kept and cloned for a later attempt.
- The sole production call of `manufacture` is inside the `retry_with_backoff` closure in `Provider::complete`, `exarch/src/provider/stream.rs`.
- The `wire.rs` tests pin the output per adapter; `manufacture_leaves_the_source_messages_untouched` pins that the shared messages are not marked.

## See also

[[internals/provider-fault-recovery|provider-fault-recovery]], [[map/exarch/provider|provider map]].
