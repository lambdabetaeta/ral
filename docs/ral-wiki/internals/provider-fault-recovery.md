---
verified_at_commit: 41f6defc5
verified_at_date: 2026-12-30
anchors: [Fault::of, ProviderError::from_genai, body_status, documented_status, reset::at, Refusal::deferred, retry_with_backoff, PATIENCE, ProviderError::mended_after, ProviderError::Truncated, STREAM_READ_TIMEOUT, Delta::Retry, Forensic::Retried]
---

# Provider fault recovery

**Recovery from a provider failure is read from the error's typed structure, never its text: each fault is a response, a transport failure or terminal, and only a 408, a 5xx, a transport failure or a waitable 429 is retried, for ten minutes.** Retry lives below the transcript ([[invariants/a-retry-never-enters-the-transcript|a-retry-never-enters-the-transcript]]), so the agent's nudge rules cover model behaviour only. A fault here is a transport outcome that is classified and recovered, not a status that propagates as in [[design/failure|failure]].

## Classification: `Fault`

`Fault::of` maps a `genai::Error` to one of three leaves ([[invariants/provider-recovery-reads-types|provider-recovery-reads-types]]):

- `Response { status, headers, body }`: a provider answered. Status and headers are optional; the body is the parsed JSON, with a gateway's relay envelope replaced by the upstream body it carries, which keeps the gateway's headers; a bare string is read as its message.
- `Transport`: a request that never produced a response, or a body that failed mid-flight. A re-issue can succeed, though the model may have been at work and its words be billed.
- `Terminal`: a request built wrong, an auth gap, a contract breach or a parse corruption. Retrying cannot help.

What `Fault::of` does not name is `Terminal`. The match of the wording is exhaustive, so a genai release that adds a variant fails to compile there; `Fault::of` itself has a last arm for the rest.

- `HttpError` is a `Response`.
- `WebModelCall` and `WebAdapterCall` descend into the webc error: a failed status is a `Response` with its headers; a reqwest error goes to the reqwest rule; a 2xx whose body is not the JSON genai required is `Terminal`.
- `WebStream` boxes its cause. A boxed `genai::Error` recurses into `Fault::of`, genai's `StreamTimeout` is `Transport`, a reqwest error goes to the reqwest rule, and anything else is `Terminal`.
- `ChatResponse` (a mid-stream error frame) is a `Response` whose body is kept whole. Its status is what `body_status` reads off the body's error object, nested or flat: a `code` that is a valid HTTP status (100 to 999), or the status that `documented_status`, the one table of names, gives its `code` or else its `type`. A name in no table leaves the status absent.
- What genai's events drop is read off the raw frames into one `Seen` for each attempt. A `response.failed` of OpenAI's Responses reaches genai as a bare sentence, so its error object is kept there and judged as a `ChatResponse`; so is a prompt that Gemini blocked, which genai passes over. Where one was seen the attempt is that failure, whatever genai made of it, unless it was cancelled.
- The reqwest rule: `Transport` exactly for connect, timeout, request, body and decode errors; a builder or redirect fault is `Terminal`.
- Every request-building, auth, mapping and stream-parse variant is `Terminal`. So is `StreamResponseNotSse`, a 2xx whose body is no event stream (a web page, say), as a 2xx that is not JSON is; a stream that is merely empty is not one.

## Verdict: `ProviderError`

`ProviderError::from_genai` turns the leaf into the failure the rest of exarch sees. Each cause is a `ServiceFailure`: the whole sentence, and the status and body of the response it came with. The parsed body is a derived view.

| leaf | variant | retried |
|---|---|---|
| `Response` 429 naming a spent quota or credit | `Api` | no |
| `Response` 429 otherwise | `Refused(Refusal)` | unless `Refusal::deferred` |
| `Response` 408 or 5xx | `Transient` | yes |
| `Response` 413, or whose message says so (`too_large`) | `TooLarge` | no |
| `Response`, any other status or none, whose message or whole body matches a context-overflow phrasing or whose `type` or `code` is one of `OVERFLOW_NAMES` | `Overflow` | no |
| `Response` otherwise | `Api` | no |
| `Transport` | `Transient` | yes |
| `Terminal` | `Terminal(ServiceFailure)` | no |

Four more variants are never produced by `from_genai`: `Unavailable` (the record could not be written before an attempt), `Cancelled` (which ends the exchange and is never recorded), `Truncated` (a reply cut at the output limit, or by a full context, with its stop reason: it is kept, for it is paid for) and `Credential` (an account could not be prepared). Of these only a `Credential` whose refresh was never sent is retried.

- A status named in a body classifies a mid-stream frame exactly as an HTTP status does: `overloaded_error` (529) and `{"code":503}` are server errors, `rate_limit_exceeded` a refusal, `authentication_error` an `Api` error.
- `Overflow` carries the `sent` and `limit` token counts when the text states them. The agent narrows the model's window, folds, and retries once.
- `TooLarge` is a request of too many bytes, which names no window. The agent folds, copying lines too, and retries once ([[internals/context-fold|context fold]]).
- A body naming a spent quota (`insufficient_quota`, `usage_not_included`, the spend-limit codes, `subscription_sharing_usage_limit_exceeded`) is `Api`: no wait refills it. Codex's `usage_limit_reached` is a `Refusal` with `Limit::Allowance`; every other 429 is `Limit::Rate`.
- The sign-in service never decides retryability; only the status and body do.

### A refusal's reset

`reset::at` takes the **latest** instant any convention names, since asking before the last named clock runs out is refused again. It reads the `retry-after-ms`, `retry-after` (seconds or HTTP-date) and `x-ratelimit-reset` / `ratelimit-reset` headers, the body keys in `BODY_KEYS`, Gemini's `RetryInfo` detail and a gateway's relayed `x-ratelimit-reset`. `epoch_or_delta` tells epoch milliseconds, epoch seconds and a delta apart by magnitude. Only when nothing structural answers does `parse_retry_after` scrape the cause text.

`Refusal::deferred` is the one verdict on the wait, shared by the retry loop, the hold and the resume: the reset, where it lies more than `PATIENCE` after the refusal. A nearer one is waited for in place, and one that names no reset is backed off from.

## Wording

`error/wording.rs` words a library error once, from the live value, by one recursion over the error and its sources. A `genai::Error` at any depth is matched by its own arm, exhaustively, so a request payload never reaches a message, a body or the log; any other error is its `Display` followed by its source's wording. The status and body are those of the response, wherever it sits in the chain. Whatever the service said, body, header or cause, has the secret of that attempt struck from it (`redacted`) before it is shortened, since a secret cut in two matches nothing; the secret is the one `auth_data` gave with the request, for a token may have been refreshed since. The requests for listings, upstreams and meters do the same in `fetch_json`. A credential refresh words its own reply, striking every token it held, and decides from the status and code whether the sign-in has expired (`RefreshFailure::Expired`) before they become text.

## The retry driver

`retry_with_backoff` makes an attempt again while a wait may mend its failure and `PATIENCE`, ten minutes from the first failure of the request, lasts. It is one budget, of time and not of tries, and the time is the bound on everything: some 25 requests at most, should each be billed.

- `ProviderError::mended_after` is the one verdict, and gives the least wait: a server-named one for a `Refused` in place, none for a `Transient` and for a sign-in whose refresh was never sent (`CredentialFailure::unsent`), as when the network is gone. Any other failure is reported at once.
- The wait is that one or the backoff, whichever is longer: half a second, doubled each time up to 30 seconds. So a server that says *at once* is not hammered. A wait begun within the ten minutes is sat out, so a reset the server named is always tried.
- Ten minutes are longer than a restart of a service or of a network. A longer outage may last hours, and then a person has to see it. On Linux and macOS its clock stands while the machine sleeps, so a sleeping laptop spends nothing.
- `Delta::Retry` tells of each failure as its wait begins. The agent is then `WaitingToRetry`, and `AwaitingModel` again when the next request goes out; only the first failure of a request is recorded (`Forensic::Retried`), which reads as a note in every window.
- A stop ends the wait within 50 ms.
- When retries run out, the last failure is reported, a `Transient` with the number of attempts (a refusal waited out stays `Refused`), and the agent comes to rest. Nothing resumes it unasked: a message does, and the failure says so, to its reader (`Remedy::AskAgain`) and to the agent that started it (`ProviderError::advice`).
- Each attempt asks its account for the credential in force and prepares it (an OAuth refresh) after the wait and before it builds the request ([[design/providers|providers]]). The request is made anew for each attempt, for the reader that its credential makes ([[invariants/a-request-is-made-for-its-reader|a-request-is-made-for-its-reader]]).

## Liveness follows response bytes

Liveness is judged by response bytes, never by decoded model output, so a model may stay semantically silent while the transport proves life, for an hour at most.

- genai owns the clock: `STREAM_HEADER_TIMEOUT` (3 min, connect to headers) and `STREAM_READ_TIMEOUT` (10 min, per raw body chunk, SSE comment lines included) are set on every request. exarch adds one of its own, `SILENCE`: a service that has sent nothing for an hour but signs of life (`ping`, `keepalive`) or errors is given up (`ProviderError::silent`), a `Transient`. Where nothing failed before it the request is made once more; after an earlier failure `PATIENCE` is over, and the run ends. The longest silent thinking seen is 100 seconds.
- Dead peers are evicted by TCP keepalives in about 75 s, so the read bound only judges a live server gone quiet. exarch speaks HTTP/1.1 alone.
- An answer that is no stream (a listing, upstreams, a meter) has 30 s, its body included (`fetch_json`); a sign-in's requests have the same or less.
- reqwest's `READ_TIMEOUT` backstops every client that shares it, held 30 s above the stream read bound so genai's named timeout wins and classifies as `Transport`.

## A stream that breaks

**A failed attempt goes to the retry driver, before prose or after it, and nothing of its answer enters the log** ([[internals/session-record|session record]]).

- The text shown so far is dropped at `Delta::Retry`, and the next attempt begins anew.
- An answer that fails for good leaves no trace of its prose.
- An answer has ended only when the service gives a reason for its end, so `StepOut::stop_reason` always is one. A stream that ends otherwise, with an end frame or without, is `Transient`; genai ends some of these like whole ones.
- **What an attempt used is said in one place, as it ends: stated, unknown or nothing** (`Delta::Spent`). A whole answer states it, or counts as one `Usage::unreported` where the count of the prompt or of the answer is missing. One that failed or was stopped counts so once a frame came that is no error and no sign of life, for from there it may be billed. It is committed before any `Forensic::Retried` record.
- A request whose end is not in the log, for the agent was dismissed as it thought, a disk is full or exarch was killed, is counted by the log: `Ledger` knows the agents whose last `TurnStarted` has had no end, and counts one unreported attempt as such an agent is closed or resumed. `Ledger::spent` counts those that still ask too, for a total that is read at the end; a window's running total does not (`Ledger::usage`).

## A deferred refusal

A deferred refusal ends the exchange and the transcript does not grow. The credential it was said to keeps the reset (`account_reading.rs`: every model for an `Allowance`, one model for a `Rate`). Each attempt checks the credential it is about to use, and is answered with the same `Refused`, unsent, only when the hold is itself deferred; so a retry that waited in place is not sent if another agent has met a deferred refusal meanwhile, and a new key or another account starts unheld; the same account signed in again does not. A reading of the meter that a person asks for (`/limits`) lifts the hold on the allowance unless a window of it is full, since more may have been bought meanwhile; a service that publishes no meter answers an empty reading, which lifts it too. At worst one request is then refused and the hold is back. A model's rate, and the readings that requests start by themselves, are not part of this. The root agent of a launch that enables it arms a one-shot wakeup at the reset (`resume_at`), which goes, with a line that says so, once an exchange ends in a whole answer; helpers do not, and their parent meets the same hold on its next request.

## Rendering

A failure has one flat reading, `summary`, which `Display` returns and `Cause::Provider` carries with the failure's advice, and one structured reading, the [[design/transcript-graphic|event]] that `record::fault::event` makes, which every reader draws. A raw response body that must appear in a message passes through `failure::response::detail`, which prefers the body's own message, names an HTML page instead of printing it, and caps every shape.

## See also

[[map/exarch/provider|provider map]], [[internals/cancellation|cancellation]], [[map/exarch/cards|cards]], [[map/exarch/agent|agent]].
