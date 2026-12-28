---
status: active
verified_at_commit: 0ba2315e5
verified_at_date: 2026-12-23
anchors: [Pool, ProviderSource, Provider, Backend, Credential::auth_data]
---

# A shared transport beneath the per-agent providers

**One engine owns the async runtime and the one client; a provider is a cheap per-agent selection over it, and each request names its own address, key and model.**

## Context

Agents run on their own threads and may each use a different account and model. If a provider owned its runtime and client, every `/model` switch would build a worker-thread pool and N agents on N models would run N pools, although the only per-agent facts are the account, the model and the tuning.

## Decision

- `Pool` (`exarch/src/provider/transport.rs`) owns the multi-thread tokio runtime, one HTTP client, and a genai client over it that is bound to nothing. It is built once per process, is part of its `ProviderStores`, and sets the price catalog loading; whoever needs the prices waits for them (`Pool::await_pricing`).
- **Each attempt builds a whole `genai::ServiceTarget`**: the address of the account's service, the authentication its credential gives at that moment, and the adapter and model. genai uses a whole target as it is, so it never looks for a key in the environment, falls back to an address of its own, or guesses an adapter from a model's name.
- Listings, a router's upstreams and the meters are asked for on the same runtime and client. Only sign-ins and the price catalog keep clients of their own, neither being asked under an account.
- Every service states its address, so no other place spells one but the two meters and the price catalog, which are asked elsewhere, and a declared endpoint is reached exactly as a built-in one is.
- A `Provider` is a backend, an account and an immutable `ModelSelection` stamp. Its `Backend::Live` holds the `Arc<Pool>`; `Backend::Scripted` holds a canned script and no runtime, so agent-loop tests never dial out.
- `ProviderSource` is the sole mint of a live `Provider`. A switch of model or account is a re-selection over the same pool, and a fork shares its parent's.
- Each agent's thread parks in `Pool::block_on` while one worker pool drives every HTTP future. Conversation state is in each agent's log, never in the transport, so sharing is sound.

## Rejected

- A runtime and client per `Provider`: every switch would rebuild the heavy part to change the light part.
- A client per account, credential or model, cached under a key: whatever the key leaves out (an address, say) reaches the wrong server, and nothing the client could bind is expensive to send with the request.

## Consequences

- One runtime for the process, the desktop's conversations included; `/model` and divergent per-agent models cost one selection each.
- A refreshed sign-in, or a changed address, is on the next request with nothing to rebuild.

## Where

`Pool` in `exarch/src/provider/transport.rs`; the target in `Provider::complete`, `exarch/src/provider/stream.rs`; `Credential::{prepare, auth_data}` in `exarch/src/provider/credential.rs`; `ProviderStores` and `ProviderSource::build` in `exarch/src/provider/source.rs`; `Provider` and `Backend` in `exarch/src/provider.rs`. Map: [[map/exarch/provider|provider]]; design: [[design/providers|providers]].
