# A provider failure's recovery is decided from the error's typed structure, never from its display text

**Whether a provider failure is retried, waited out, or reported is read from the variant, status, headers and parsed body of the `genai::Error`, never from its `Display` string.**

## Why

- A string heuristic both over- and under-matches, and silently changes meaning when a dependency rewords a message.
- The match that words a failure is exhaustive over `genai::Error`, so a new variant in a dependency bump is a compile error there. `Fault::of` takes what it does not name for `Terminal`, which is never retried.
- Two readers of provider-authored body text remain, and neither reads `Display`: the context-overflow phrasings, which only select `Overflow` (never retried), and the last-resort `Retry-After` scrape, used only when no header or body key names a reset.

## Where

- `Fault::of`, `of_webc`, `of_boxed`, `of_reqwest` and `ProviderError::from_genai` in `exarch/src/provider/error.rs`: `Transport` is only a reqwest connect, timeout, request, body or decode error or genai's `StreamTimeout`.
- Pinned in `exarch/src/provider/error/tests.rs` by the `from_genai_*` tests. `from_genai_unknown_boxed_error_and_non_json_response_stay_terminal` gives a stream error whose message text reads like a transport failure and requires `Terminal`.

## See also

[[internals/provider-fault-recovery|provider-fault-recovery]], [[invariants/a-retry-never-enters-the-transcript|a-retry-never-enters-the-transcript]].
