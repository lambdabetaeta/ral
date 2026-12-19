---
generated_at_commit: dbb9e994d13b56b9476a77a1a14a493f7db25245
generated_at_date: 2026-12-19
covers_paths: [exarch/src/provider.rs, exarch/src/provider/, exarch/src/wallet.rs]
---

# Map: exarch / provider

**`provider.rs` is the LLM facade over genai; this page maps identity, credentials, bureau, catalogs, streaming, retry and usage modules.** History belongs to the transcript; the provider only sends a request and parses the reply. The design is [[design/providers|providers]], the failure half is [[internals/provider-fault-recovery|provider-fault-recovery]].

## Facade

- `provider.rs`: `Provider` (a `Backend` of `Live` or `Scripted`, an `Account`, an immutable `Selected`), `Provider::complete` (checks holds, streams, settles), `meter_after_sync` (attempt callback), `admit_login`, `credential_files` (every file holding one of our credentials, denied by `policy::for_invocation`).
- `bureau.rs`: `Bureau` (`Live { engine, holdings }` or `Scripted`) is the only place a live `Provider` is minted (`Bureau::build`, taking a `Choice`); `Holdings` bundles the credential store, model catalog and `Rations` behind two mutexes (store first), with `Holdings::change` as the one route for store changes.
- `scripted.rs`: `Script`, canned replies for `Backend::Scripted`.

## Identity and credentials

- `identity.rs`: `Service`, `Account`, `AccountId`, `ServiceName`, `Login`, `Auth`, `Billing`, `Meter`, `ModelProtocol`, `HostedSearch`; `built_in_services` (ten key-bearing services and the three `Login::ALL` sign-ins); `label` and `label_in_service`; `key_var`; `adapter_for_protocol`.
- `credential.rs`: `CredentialStore` over `AccountEntry` values (key environment and vault layers, an OAuth handle, or keyless); `resolve_and_scrub`, `read_vault`, `save_key`, `forget_key`, `retire`, `roster`; `well_formed_key`; the `seal` and `erase` scrub.
- `keychain.rs`: `Keychain::for_app`, the platform credential manager behind one `keyring` entry per `(app, account id)`, with an owner-only `keys.json` fallback; `Vault` says where secrets land.
- `accounts.rs`: the rows an accounts screen draws (`Entry`, `Source`), `declare_endpoint`, `declared_endpoints`, `withdrawable`, `checked_key`, `find`.
- `../wallet.rs`: `Wallet` (`of`, `prepare`, `set_key`, `forget_key`, `add_endpoint`, `forget_endpoint`), the one route by which a product changes its keys and declarations.
- `oauth/`: `mod.rs` (`OAuthToken`, `Grant`, `SignIn`, `Method`, `login_flow`, `token_path`, `Revocation`, the flat store schema, `RefreshError`); `chatgpt.rs`, `codex.rs`, `grok.rs` (issuer-specific flows); `session.rs` (`CredentialHandle`, `StoreLease`, the process-lived refresh executor, `DEADLINE`, `EXCHANGE_BUDGET`); `loopback.rs` (the browser-callback listener, `CALLBACK_PATH`); `json.rs`.

## Catalogs and selection

- `models.rs`: `ModelCatalog` (memoised, disk-cached listings), `LiveSource`, `Listed`, `ProviderEndpoint` (an endpoint without a tag is no upstream, and is not listed), `list_login`, `plan_models`, `listing_of`; `models/native.rs`: one `Native` row each for Anthropic, DeepSeek and Gemini, with `Native::of` the only adapter pick.
- `listing.rs`: `FetchState`, `Fetches` and `Listing`, the picker-side background fetching shared by the TUI and the desktop window.
- `state.rs`: `State` (account, model, via; tuning never persisted), `Opening` (`Named`, `Restored`, `Choose`), `named`.
- `roles.rs`: `Roles`, models bound to names by `--role` for spawned agents, minted once at launch through `Bureau::build`.
- `via.rs`: `Via`, the ordered upstream tags sent as `provider.order` with fallbacks off. `Via::new` is its one constructor, so the flag, the saved state, a record and the picker all meet `check`.
- `request.rs`: `Tuning`, `EFFORT_LADDER` and per-request `ChatOptions`; `tools.rs`: `ToolSpec` and `Toolset`, wire definitions only (dispatch is `agent::tools`).

## Allowances and cost

- `allowance.rs`: `Allowance`, `Scope`, `Consumption`, the `MeterSource` seam, `LiveMeters`, `Survey`; `allowance/meters/`: `codex.rs` and `openrouter.rs`, one module per `Meter` variant.
- `rations.rs`: `Rations`, the per-account record of the last meter reading, the user's rung latches and the instants refusals hold a model or account until; `check_hold` before a send, `refresh` after its first sync, and `settle` after the response.
- `pricing.rs`: the OpenRouter catalog fetched once per process, `ModelPricing::dollars`, `ModelCaps`, and the native DeepSeek rate table.
- `usage.rs`: `Usage` (with `unreported`, `measured_input`), `UsageParts` and `humanize_tokens`, the one token formatter.

## Streaming, retry and errors

- `transport.rs`: `Pool` (the process-wide tokio runtime, the prompt-cache key and the transport cache), `Transport` (a genai client bound to one credential and adapter; `metered`, `prepare`), `TransportKey`, `build_client`.
- `stream.rs`: `Pool::complete`, the streaming attempt loop; `Delta` (`Say`, `Think`, `Retry`), `StepOut` (the captured assistant message with its calls in its parts), `Served`, `step_out_from_end`, `stalled_step_out`.
- `wire.rs`: `manufacture` and `Sealed`, the one builder of an owned `genai::ChatRequest`; `tool_defs`.
- `retry.rs`: `retry_with_backoff`, `Attempt`, `budget`, `Wait`, `Recovery`, the attempt and delay constants.
- `error.rs` and `error/projection.rs`: `ProviderError`, `Refusal`, `Limit`, `CutShort`, `CancelSite`, `Fault`, `from_genai`, projecting into `crate::failure` (`ServiceFailure`, `ProviderFailure`, `GenaiFailure`, `ReqwestFailure`, `WebcFailure`, `CredentialFailure`, `ProviderRefusalCause`, `RetryableProviderCause`, with OpenRouter JSON unwrapping in `failure/response.rs`, [[map/exarch|exarch]]); `reset.rs`: `at`, `unwaitable`, `limit`, `BODY_KEYS`.
- `tls.rs`: the bundled-root TLS client, `STREAM_HEADER_TIMEOUT`, `STREAM_READ_TIMEOUT` and the keepalive bounds.

## See also

[[design/providers|providers]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[invariants/one-provider-request-per-attempt|one-provider-request-per-attempt]], [[decisions/260625_shared-transport|shared-transport]], [[map/exarch/agent|agent]], [[map/exarch/policy|policy]], [[map/synod|synod]].
