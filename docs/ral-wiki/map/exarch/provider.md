---
generated_at_commit: 41f6defc5
generated_at_date: 2026-12-30
covers_paths: [exarch/src/provider.rs, exarch/src/provider/, exarch/src/account_store.rs]
---

# Map: exarch / provider

**`provider.rs` is the LLM facade over genai; this page maps identity, credentials, provider sources, catalogs, streaming, retry and usage modules.** History belongs to the transcript; the provider only sends a request and parses the reply. The design is [[design/providers|providers]], the failure half is [[internals/provider-fault-recovery|provider-fault-recovery]].

## Facade

- `provider.rs`: `Provider`, `Backend`, `ModelSelection`, `Admission` and `Submission` (the model's own request, or an errand; `unrecorded` admits a request made for no agent), shared by the attempt loop, credential refresh, catalog and meters; `fetch_json`, the request of the catalog and meters, admitted immediately before its send and given 30 s, over `sent_json`, which a sign-in uses too, and `json_body`, the status check and decode (pricing sends its own request); `EXECUTOR`, the one tokio runtime; `named`; `credentials_dir`, the folder that holds an app's keys and sign-ins, `move_credentials`, which a program's start calls for what an earlier version kept outside it, and `credential_places`, what a sandbox hides.
- `source.rs`: `PickByName` is the model that a person picks, and `ProviderSource::choice` finds its account; `ProviderSource::build` mints providers from a `Choice` and `ProviderSource::reopen` rebuilds a recorded `ModelSelection`, offline; `ProviderStores` bundles the engine, the credential store and the model catalog that an application shares.
- `scripted.rs`: `Script`, canned replies for `Backend::Scripted`.

## Identity and credentials

- `identity.rs`: `Service`, `Account`, `AccountId`, `ServiceName`, `Login`, `Auth`, `Billing`, `Prices`, `Meter`, `ModelProtocol`, `HostedSearch`; `built_in_services` (ten key-bearing services and the three `Login::ALL` sign-ins); `label` and `label_in_service`; `matching`, the accounts a typed name answers to; `key_var`; `adapter_for_protocol`.
- `credential.rs`: `Credential` (a key, a sign-in or none; `prepare`, `auth_data`) and `AccountCredentials`, the environment's, the saved one and a declared service's fall-back to none, which every clone of an `Account` shares; `Account::{credential, is_available, tails}`; `CredentialStore`, the known accounts (`resolve_and_scrub`, `of`, `hand_on`), which only a reading changes: `begin` numbers it, `renew` takes on the declarations and sign-ins and `keep` one key, each only of the latest, and `suspend` drops an account until a reading finds it; `Secret` and `redacted`; the `seal` and `erase` scrub.
- `keychain.rs`: `Keychain::for_app`, the platform credential manager behind one `keyring` entry per `(app, account id)`, which holds a key or an MCP token and the address that it was saved for, with an owner-only `credentials/keys.json` fallback; `Keychain::vault` says where secrets land. Built for tests (`test-util`, which no release has), a program uses that file alone, so none that a test starts reads the keys of whoever runs it. On a Mac an app signed ad hoc is asked by the keychain again after every update before the new build may read a saved key; an exarchate still running the old build keeps reading it.
- `accounts.rs`: the rows an accounts screen draws (`AccountRow`, `CredentialSource`), `declare_endpoint`, `checked_key`, `find`.
- `../account_store.rs`: `AccountStore` (`of`, over the config files as read; `settings`, their join with `Kept`, what exarch keeps in `kept.json`; `prepare`, `swept`, `read`), `refresh`, the one reading of the stores, and `change`, the one route by which a product changes its keys and declarations: only it gives a `Writing` (`set_key`, `forget_key`, `add_endpoint`, `undeclare`), and it reads the stores after it. `keep_open` reads and writes `exarchate-idle` in `Kept`, which an app offers as a choice. `mcp_servers`, `mcp_token`, `save_mcp_token` and `forget_mcp_token` keep the tokens of MCP servers, which are in no `CredentialStore`.
- `oauth/`: `mod.rs` (`OAuthToken`, `Grant`, `SignIn`, `Method`, `login_flow`, `Revocation`, `stored` and `accounts`, which say why a store cannot be read, `RefreshError`, and `renew`, the one refresh exchange, asked and patched as each `Grant` needs); `store.rs` (the accounts on disk: `TOKEN_FILE`, `LOCK_FILE`, the flat store schema); `chatgpt.rs`, `codex.rs`, `grok.rs` (issuer-specific flows); `session.rs` (`CredentialHandle`, `StoreLease`, the process-lived refresh executor, `DEADLINE`, `EXCHANGE_BUDGET`); `loopback.rs` (the browser-callback listener, a task for each connection, `CALLBACK_PATH`).

## Catalogs and selection

- `models.rs`: `Account::listing` and `ModelCatalog::{listing, fetch}` (`Account::listing` is what was last told, at any age; `listing` answers it if fresh and the `ListingNeed` accepts it, else fetches; the disk cache), `LiveSource`, `ListedModel`, `ProviderEndpoint` (an endpoint without a tag is no upstream, and is not listed), `list_login`, `plan_models`; `models/native.rs`: one `Native` row each for Anthropic, Gemini and the OpenAI shape every other service answers, with `Native::of` the only adapter pick.
- `listing.rs`: `fetch_lists` asks several accounts at once for their models, for `/model` and the desktop's menu; `FetchState` is how far one has come.
- `state.rs`: `State` (account, model, via; tuning never persisted), `InitialChoice` (`Named`, `Restored`, `Choose`), `named`.
- `roles.rs`: `Roles`, models bound to names by `--role` for spawned agents, minted once at launch through `ProviderSource::build`.
- `via.rs`: `UpstreamList`, the ordered upstream tags sent as `provider.order` with fallbacks off. `TryFrom<Vec<String>>` is its one constructor, so the flag, the saved state, a record and the picker all meet its checks.
- `request.rs`: `Request<'a>`, with the transcript as a function of the `Reader`; `Tuning`, `EFFORT_LADDER` and per-request `ChatOptions`; `tools.rs`: `ToolSpec`, `Toolset`, `RAL`, `THINKING`, `CALL_TIMEOUT_SECS` (60 s default) and `DESCRIPTION_MAX` (60 characters); dispatch is on [[map/exarch/tools|tools]].

## Allowances and cost

- `allowance.rs`: `Allowance`, `Scope`, `Consumption`, `read` (a meter under a credential), `survey` (every account's reading, read concurrently); `allowance/meters/`: `codex.rs` and `openrouter.rs`, one module per `Meter` variant.
- `account_reading.rs`: `AccountReading`, what a service has said to one credential, its listing included, and `Credential::{check, meter, settle, reading, climb, land, answer}` over it.
- `pricing.rs`: the OpenRouter catalog, kept in the app's state directory (which no confined agent may write) and asked for again only when a day old, the kept one serving however old where it cannot be; a process reads it once, asking in the background until it has one (a start waits for the first ask alone, at most 10 s), `price`, `ModelPricing::dollars`, `ModelCaps` (whose `sees` reads the input modalities), and the native DeepSeek rate table.
- `usage.rs`: `Usage` (with `unreported`, `unpriced`, `searched`, `measured_input`, `exact_dollars`), `UsageParts` and `humanize_tokens`, the one token formatter.

## Streaming, retry and errors

- `transport.rs`: `Pool`, the one HTTP client and genai over it; `await_pricing`. The prompt-cache key names the agent and its exarchate, and comes with each request (`Agent::cache_key`).
- `stream.rs`: `Provider::complete`, the admitted streaming attempt loop; `Delta` (whose `Spent` says what an attempt used, once as it ends), `StepOut`, `Served`, and `Seen`, what the raw frames of one attempt say beyond genai's events; `SILENCE`.
- `thinking.rs`: `Reader`, who reads a request and so writes its reply under `Reader::label`; `Reader::fit`, what of a past turn he takes: the ids of its calls, a line for each picture he cannot see, and the thoughts he takes back, by their `ReplyAuthor`; `keep_thoughts` and `Order`, which of a Claude's own reply can ever be sent back.
- `genai_request.rs`: `manufacture`, the one builder of a `genai::ChatRequest`, which sends exarch's system messages in place as bracketed user ones; `tool_defs`.
- `retry.rs`: `retry_with_backoff`, `PATIENCE`, `Refusal::deferred`.
- `error.rs`: `ProviderError`, `Refusal`, `Limit`, `Fault`, `from_genai`; `error/wording.rs`: the one wording of a library error into `crate::failure::ServiceFailure` (`chat_failure`, `worded`, `worded_struck`); `failure/response.rs` is the one reader of what a service says of its failure (`message`, `detail`), OpenRouter's relay envelope included, and `failure/credential.rs` holds `CredentialFailure` ([[map/exarch|exarch]]); `reset.rs`: `at`, `unwaitable`, `limit`, `BODY_KEYS`.
- `tls.rs`: bundled-root `client` with redirects and transport retries disabled; `STREAM_HEADER_TIMEOUT`, `STREAM_READ_TIMEOUT` and the keepalive bounds.

## See also

[[design/providers|providers]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[invariants/a-request-is-made-for-its-reader|a-request-is-made-for-its-reader]], [[invariants/what-is-learnt-under-a-credential-goes-with-it|what-is-learnt-under-a-credential-goes-with-it]], [[map/exarch/agent|agent]], [[map/exarch/policy|policy]], [[map/synod|synod]].
