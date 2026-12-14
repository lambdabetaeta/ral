---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [Pool, Bureau, Provider, Backend, TransportKey]
---

# A shared transport beneath the per-agent providers

**One process-wide transport pool owns the async runtime and clients; a provider is a cheap per-agent selection over it.**

## Context

Agents run on their own threads and may each use a different account and model. If a provider owned its runtime and client, every `/model` switch would build a worker-thread pool and N agents on N models would run N pools, although the only per-agent facts are the account, the model and the tuning.

## Decision

- `Pool` (`exarch/src/provider/transport.rs`) owns the multi-thread tokio runtime, the process's prompt-cache key and a cache of `Transport`s. It is built once per process and primes the pricing catalog.
- A `Transport` is a genai client bound to one credential and one wire adapter. The cache key (`TransportKey`) is the account, a fingerprint of the credential and the adapter, not the model: the model rides each request, and only an API-key OpenAI account splits by adapter, because the model picks Completions or Responses. An OAuth credential fingerprints as one variant, since the transport holds the shared credential handle and a refresh never needs a new transport.
- A `Provider` is a backend, an account and an immutable `Selected` stamp. Its `Backend::Live` holds an `Arc<Pool>` and an `Arc<Transport>`; `Backend::Scripted` holds a canned script and no runtime, so agent-loop tests never dial out.
- `Bureau` is the sole mint of a live `Provider`. A switch of model or account is a re-selection over the same pool, and a fork shares its parent's.
- Each agent's thread parks in `Pool::block_on` while one worker pool drives every HTTP future. Conversation state is in each agent's log, never in the transport, so sharing is sound.

## Rejected

- A runtime and client per `Provider`: every switch would rebuild the heavy part to change the light part.
- A client per model: the client binds credential and adapter, and the model is a per-request argument.

## Consequences

- One runtime for the process; `/model` and divergent per-agent models cost one selection each.
- A rotated API key misses the cache by fingerprint and rebuilds its transport; a refreshed OAuth token does not.

## Where

`Pool`, `Transport` and `TransportKey` in `exarch/src/provider/transport.rs`; `Bureau::build` in `exarch/src/provider/bureau.rs`; `Provider` and `Backend` in `exarch/src/provider.rs`. Map: [[map/exarch/provider|provider]]; design: [[design/providers|providers]].
