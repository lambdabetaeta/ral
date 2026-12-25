---
verified_at_commit: e19066f20
verified_at_date: 2026-12-25
anchors: [Fault::of, ProviderError::from_genai, body_status, documented_status, reset::at, Refusal::recovery, Wait::patient, retry_with_backoff, budget, stalled_step_out, STREAM_READ_TIMEOUT, Delta::Retry, Forensic::Retried]
---

# Provider fault recovery

**Recovery from a provider failure is read from the error's typed structure, never its text: each fault is a response, a transport failure or terminal, and only a 5xx, a transport failure or a waitable 429 is retried.** Retry lives below the transcript ([[invariants/a-retry-never-enters-the-transcript|a-retry-never-enters-the-transcript]]), so the agent's nudge rules cover model behaviour only. A fault here is a transport outcome that is classified and recovered, not a status that propagates as in [[design/failure|failure]].

## Classification: `Fault`

`Fault::of` maps a `genai::Error` to one of three leaves ([[invariants/provider-recovery-reads-types|provider-recovery-reads-types]]):

- `Response { status, headers, body }`: a provider answered. Status and headers are optional; the body is the parsed JSON, with a gateway's relay envelope replaced by the upstream body it carries.
- `Transport`: a request that never produced a response, or a body that failed mid-flight. Nothing reached the model, so a re-issue can succeed.
- `Terminal`: a request built wrong, an auth gap, a contract breach or a parse corruption. Retrying cannot help.

The match is exhaustive, with no wildcard arm: a genai release that adds a variant fails to compile at `Fault::of` instead of defaulting to retry or to surface.

- `HttpError` is a `Response`.
- `WebModelCall` and `WebAdapterCall` descend into the webc error: a failed status is a `Response` with its headers; a reqwest error goes to the reqwest rule; a 2xx whose body is not the JSON genai required is `Terminal`.
- `WebStream` boxes its cause. A boxed `genai::Error` recurses into `Fault::of`, genai's `StreamTimeout` is `Transport`, a reqwest error goes to the reqwest rule, and anything else is `Terminal`.
- `ChatResponse` (a mid-stream error frame) is a `Response` whose body is kept whole. Its status is what `body_status` reads off the body's error object, nested or flat: a `code` that is a valid HTTP status (100 to 999), or the status that `documented_status`, the one table of names, gives its `code` or else its `type`. A name in no table leaves the status absent.
- A `response.failed` of OpenAI's Responses reaches genai as a bare sentence, so `Frames` keeps the error object off the raw frame, and it is judged as a `ChatResponse`.
- The reqwest rule: `Transport` exactly for connect, timeout, request, body and decode errors; a builder or redirect fault is `Terminal`.
- Every request-building, auth, mapping and stream-parse variant is named in the `Terminal` arm. So is `StreamResponseNotSse`, a 2xx whose body is no event stream (a web page, say), as a 2xx that is not JSON is; a stream that is merely empty is not one.

## Verdict: `ProviderError`

`ProviderError::from_genai` turns the leaf into the failure the rest of exarch sees. Each cause is a `ServiceFailure`: the whole sentence, and the status and body of the response it came with. The parsed body is a derived view.

| leaf | variant | retried |
|---|---|---|
| `Response` 429 naming a spent quota or credit | `Api` | no |
| `Response` 429 otherwise | `Refused(Refusal)` | in place only when `Refusal::recovery` is `InPlace` |
| `Response` 5xx | `Transient` | yes |
| `Response` 413, or whose message says the payload size exceeds the limit | `TooLarge` | no |
| `Response`, any other status or none, whose message matches a context-overflow phrasing or whose `type` or `code` is `context_length_exceeded` | `Overflow` | no |
| `Response` otherwise | `Api` | no |
| `Transport` | `Transient` | yes |
| `Terminal` | `Terminal(ServiceFailure)` | no |

Four more variants are never produced by `from_genai`: `Unavailable` (the record could not be written before an attempt), `Cancelled` (which ends the exchange and is never recorded), `Truncated` (a reply cut short, carrying `CutShort::OutputCap` or `CutShort::Stalled`) and `Credential` (an account could not be prepared). None is retried.

- A status named in a body classifies a mid-stream frame exactly as an HTTP status does: `overloaded_error` (529) and `{"code":503}` are server errors, `rate_limit_exceeded` a refusal, `authentication_error` an `Api` error.
- `Overflow` carries the `sent` and `limit` token counts when the text states them. The agent narrows the model's window, folds, and retries once.
- `TooLarge` is a request of too many bytes, which names no window. The agent folds, copying lines too, and retries once ([[internals/context-fold|context fold]]).
- A body naming a spent quota (`insufficient_quota`, `usage_not_included`, the spend-limit codes, `subscription_sharing_usage_limit_exceeded`) is `Api`: no wait refills it. Codex's `usage_limit_reached` is a `Refusal` with `Limit::Allowance`; every other 429 is `Limit::Rate`.
- The sign-in service never decides retryability; only the status and body do.

### A refusal's reset

`reset::at` takes the **latest** instant any convention names, since asking before the last named clock runs out is refused again. It reads the `retry-after-ms`, `retry-after` (seconds or HTTP-date) and `x-ratelimit-reset` / `ratelimit-reset` headers, the body keys in `BODY_KEYS`, Gemini's `RetryInfo` detail and a gateway's relayed `x-ratelimit-reset`. `epoch_or_delta` tells epoch milliseconds, epoch seconds and a delta apart by magnitude. Only when nothing structural answers does `parse_retry_after` scrape the cause text.

`Refusal::recovery` is the one reading of the wait, shared by the retry loop, the hold, the resume and the renderers:

- `InPlace(Some(wait))`: the reset is within the patient ceiling; only `Wait::patient` makes a `Wait`.
- `InPlace(None)`: no reset is named; back off.
- `Deferred(at)`: the reset lies past the ceiling.

## Wording

`error/wording.rs` words a library error once, from the live value, by one recursion over the error and its sources. A `genai::Error` at any depth is matched by its own arm, exhaustively, so a request payload never reaches a message, a body or the log; any other error is its `Display` followed by its source's wording. The status and body are those of the response, wherever it sits in the chain. Whatever the service said, body, header or cause, has the secret of that attempt struck from it (`redacted`) before it is shortened, since a secret cut in two matches nothing; the secret is the one `auth_data` gave with the request, for a token may have been refreshed since. The requests for listings, upstreams and meters do the same in `fetch_json`. A credential refresh words its own reply, striking every token it held, and decides from the status and code whether the sign-in has expired (`RefreshFailure::Expired`) before they become text.

## The retry driver

`retry_with_backoff` runs an `Attempt` (`Done(T)` or `Failed(ProviderError)`) and consults `budget`, the single retry verdict that `ProviderError::retryable` also exposes.

| failure | attempts that may end so | delay ceiling |
|---|---|---|
| `Transient` | `MAX_ATTEMPTS` = 3 | `MAX_DELAY_MS` = 8 s |
| `Refused`, `InPlace` | `RATE_LIMIT_MAX_ATTEMPTS` = 6 | `RATE_LIMIT_MAX_DELAY_MS` = 30 s |

- The two budgets are counted apart: a failure is judged, and backed off, by the failures of its own kind in this call.
- Backoff is `BASE_DELAY_MS` (750 ms) doubled per failure, capped at the ceiling. A server-named `Wait` replaces the curve; it needs no cap because `Wait::patient` refuses one past the ceiling.
- A `Transient` out of budget is stamped with how many there were. Any other variant surfaces at once, so a 4xx never spends the budget.
- Cancellation races the backoff sleep and is never retried.
- Each attempt is told the failure it replaces, and the stream emits it as `Delta::Retry` before the new attempt's deltas.
- Each attempt asks its account for the credential in force and prepares it (an OAuth refresh) after the wait and before it builds the request ([[design/providers|providers]]). The request is built once per attempt ([[invariants/one-provider-request-per-attempt|one-provider-request-per-attempt]]).

## Liveness is wire progress

Liveness is judged by bytes on the wire, never by decoded model output, so a model may stay semantically silent as long as the transport proves life.

- genai owns the clock: `STREAM_HEADER_TIMEOUT` (3 min, connect to headers) and `STREAM_READ_TIMEOUT` (10 min, per raw body chunk, SSE comment lines included) are set on every request. exarch keeps no timer of its own in the stream loop, only the cancel arms; a heartbeat event proves nothing there.
- Dead peers are evicted by HTTP/2 PING and TCP keepalives in about 45 s, so the read bound only judges a live server gone quiet.
- reqwest's `READ_TIMEOUT` backstops every client that shares it, held 30 s above the stream read bound so genai's named timeout wins and classifies as `Transport`.

## A stream that breaks

Only answer prose survives into the transcript, so streaming adds a rule to the driver:

- A failure before any non-whitespace answer text goes to the driver, even after reasoning or tool-call chunks; the abandoned attempt's output is sealed at the `Delta::Retry` boundary.
- A failure after prose that `retryable` would retry commits the prefix as a `CutShort::Stalled` step through `stalled_step_out`, returned as `Attempt::Done`, and the agent's stall nudge asks the model to continue. `ProviderError::stall_cause` is the one place a survived stall is told from a fatal error.
- A failure after prose that is not retryable surfaces as itself.
- A stream that ends without an end frame is `Transient`.
- Generated work (any tool, signature, reasoning or text chunk) is counted: an attempt that generated and then failed, was refused or was cancelled emits `Delta::Lost` with one `Usage::unreported` as it fails, whether or not another attempt follows, so it is committed before any `Forensic::Retried` record. A completed `End` uses its own report, or one unreported fallback.

## A deferred refusal

A `Deferred` refusal ends the exchange and the transcript does not grow. The credential it was said to keeps the reset (`rations.rs`: every model for an `Allowance`, one model for a `Rate`). Each attempt checks the credential it is about to use, and is answered with the same `Refused`, unsent, only when the hold is `Deferred`; so a retry that waited in place is not sent if another agent has met a deferred refusal meanwhile, and a new key or sign-in starts unheld. A reading of the meter that a person asks for (`/limits`) lifts the hold on the allowance unless a window of it is full, since more may have been bought meanwhile; a service that publishes no meter answers an empty reading, which lifts it too. At worst one request is then refused and the hold is back. A model's rate, and the readings that requests start by themselves, are not part of this. The root agent of a launch that enables it arms a one-shot wakeup at the reset (`resume_at`); helpers do not, and their parent meets the same hold on its next request.

## Rendering

A failure has one flat reading, `summary`, which `Display` returns and `Cause::Provider` carries with the failure's advice, and one structured reading, the [[design/transcript-graphic|event]] that `record::fault::event` makes, which every reader draws. A raw response body that must appear in a message passes through `failure::response::detail`, which prefers the body's own message, names an HTML page instead of printing it, and caps every shape.

## See also

[[map/exarch/provider|provider map]], [[internals/cancellation|cancellation]], [[map/exarch/cards|cards]], [[map/exarch/agent|agent]].
